//! TCP clients: login, their commands to the KAT500, and every change back to them.

use crate::{
    config::Live,
    kat, log,
    proto::{parse_client_line, ClientCmd, TunerState},
    serial::Job,
};
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{Receiver, Sender},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

/// The logged-in clients, for sending them changes.
#[derive(Default)]
pub struct Hub {
    clients: Mutex<Vec<(u64, TcpStream)>>,
    next_id: AtomicU64,
}

impl Hub {
    fn add(&self, stream: TcpStream) -> Option<u64> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let s = stream.try_clone().ok()?;
        let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
        self.clients.lock().unwrap().push((id, s));
        Some(id)
    }

    /// How many clients are logged in (for the Windows tray tooltip).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn count(&self) -> usize {
        self.clients.lock().unwrap().len()
    }

    fn remove(&self, id: u64) {
        self.clients.lock().unwrap().retain(|(i, _)| *i != id);
    }

    /// Send lines to every client; drop any that cannot take them.
    pub fn broadcast(&self, lines: &[String]) {
        let text = join(lines);
        self.clients
            .lock()
            .unwrap()
            .retain_mut(|(_, s)| s.write_all(text.as_bytes()).is_ok());
    }

    pub fn send_to(&self, id: u64, lines: &[String]) {
        if lines.is_empty() {
            return;
        }
        let text = join(lines);
        let mut clients = self.clients.lock().unwrap();
        if let Some((_, s)) = clients.iter_mut().find(|(i, _)| *i == id) {
            let _ = s.write_all(text.as_bytes());
        }
    }
}

fn join(lines: &[String]) -> String {
    let mut t = String::new();
    for l in lines {
        t.push_str(l);
        t.push('\n');
    }
    t
}

/// Open the TCP port (separate from serve, so a port in use is reported at once).
pub fn listen(addr: &str) -> std::io::Result<TcpListener> {
    let listener = TcpListener::bind(addr)?;
    // serve polls, so it can switch to a new port from the window
    listener.set_nonblocking(true)?;
    log(&format!("Listening on {}", addr));
    Ok(listener)
}

/// Take clients for ever. A listener sent on `replace` takes over from the current
/// one (a new TCP port from the window); the old one is closed.
pub fn serve(
    mut listener: Option<TcpListener>,
    live: Arc<Live>,
    hub: Arc<Hub>,
    state: Arc<Mutex<TunerState>>,
    jobs: Sender<Job>,
    replace: Receiver<TcpListener>,
) {
    loop {
        while let Ok(l) = replace.try_recv() {
            listener = Some(l);
        }
        let accepted = match &listener {
            Some(l) => l.accept(),
            None => Err(std::io::ErrorKind::WouldBlock.into()),
        };
        let stream = match accepted {
            Ok((s, _)) => s,
            Err(_) => {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        // Sockets from a non-blocking listener are non-blocking too on Windows
        let _ = stream.set_nonblocking(false);
        let (hub, state, jobs) = (hub.clone(), state.clone(), jobs.clone());
        let cfg = live.get();
        thread::spawn(move || client(stream, &cfg.user, &cfg.password, &hub, &state, &jobs));
    }
}

fn client(
    stream: TcpStream,
    user: &str,
    pass: &str,
    hub: &Hub,
    state: &Mutex<TunerState>,
    jobs: &Sender<Job>,
) {
    let peer = stream
        .peer_addr()
        .map(|a| a.to_string())
        .unwrap_or_else(|_| "?".into());
    let _ = stream.set_nodelay(true);
    let Ok(read_half) = stream.try_clone() else { return };
    let mut reader = BufReader::new(read_half);
    let mut out = stream;
    let mut id: Option<u64> = None;
    let need_login = !pass.is_empty();

    // Without a password every client is in at once
    if !need_login {
        id = welcome(&mut out, hub, state, &peer);
    }

    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let Some(cmd) = parse_client_line(&line) else {
            continue;
        };
        if let ClientCmd::Login { user: u, pass: p } = &cmd {
            if id.is_some() {
                continue;
            }
            if u == user && p == pass {
                let _ = out.write_all(b"server::login::OK\n");
                id = welcome(&mut out, hub, state, &peer);
            } else {
                log(&format!("{}: wrong login", peer));
                let _ = out.write_all(b"server::login::Failed\n");
                break;
            }
            continue;
        }
        let Some(client_id) = id else {
            // Commands before a login are ignored
            continue;
        };
        let job = match cmd {
            ClientCmd::Mode(m) => Job::Cmd(kat::cmd_mode(m)),
            ClientCmd::Antenna(a) => Job::Cmd(kat::cmd_antenna(a)),
            ClientCmd::Tune(true) => Job::Cmd(kat::CMD_TUNE.into()),
            ClientCmd::Tune(false) => Job::Cmd(kat::CMD_CANCEL_TUNE.into()),
            ClientCmd::ClearFault => Job::Cmd(kat::CMD_CLEAR_FAULT.into()),
            ClientCmd::Band(b) => Job::Cmd(kat::cmd_band(b)),
            ClientCmd::Freq(k) => Job::Cmd(kat::cmd_freq(k)),
            ClientCmd::Raw(c) => {
                let c = if c.ends_with(';') { c } else { format!("{};", c) };
                Job::Raw { client: client_id, cmd: c }
            }
            ClientCmd::Status => {
                let lines = snapshot(state);
                hub.send_to(client_id, &lines);
                continue;
            }
            ClientCmd::Login { .. } => continue,
        };
        let _ = jobs.send(job);
    }

    if let Some(i) = id {
        hub.remove(i);
        log(&format!("{} disconnected", peer));
    }
}

fn snapshot(state: &Mutex<TunerState>) -> Vec<String> {
    state
        .lock()
        .unwrap()
        .lines()
        .into_iter()
        .map(|(_, l)| l)
        .collect()
}

/// Send a new client every value, then add it to the hub.
fn welcome(out: &mut TcpStream, hub: &Hub, state: &Mutex<TunerState>, peer: &str) -> Option<u64> {
    log(&format!("{} connected", peer));
    let lines = snapshot(state);
    let _ = out.write_all(join(&lines).as_bytes());
    hub.add(out.try_clone().ok()?)
}
