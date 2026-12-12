//! The serial link: owns the KAT500 port, sends client commands, polls the tuner and
//! passes every change on to the clients. Reopens the port if it goes away.

use crate::{
    config::{Config, Live},
    kat::{self, Reply, ReplySplitter},
    log,
    net::Hub,
    proto::TunerState,
};
use serialport::SerialPort;
use std::{
    io::{Read, Write},
    sync::{mpsc::Receiver, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

/// Something for the KAT500.
pub enum Job {
    /// A command from a client (already in KAT500 form).
    Cmd(String),
    /// server::raw: sent as is; the replies that follow go back to that client.
    Raw { client: u64, cmd: String },
}

/// No reply for this long: the link is down, wake the KAT500 again.
const LINK_TIMEOUT: Duration = Duration::from_secs(3);
/// A write that makes no progress for this long means the port is stuck.
const WRITE_TIMEOUT: Duration = Duration::from_secs(1);
/// Slow poll (mode, antenna, band, frequency, fault) every this many cycles.
const SLOW_EVERY: u32 = 5;

pub fn spawn(
    live: Arc<Live>,
    state: Arc<Mutex<TunerState>>,
    hub: Arc<Hub>,
    jobs: Receiver<Job>,
    verbose: bool,
) {
    thread::spawn(move || {
        let mut last_error = String::new();
        let mut last_gen = live.serial_gen();
        loop {
            let gen = live.serial_gen();
            if gen != last_gen {
                last_error.clear();
                last_gen = gen;
            }
            let cfg = live.get();
            let error = match open(&cfg) {
                Ok(port) => {
                    last_error.clear();
                    set_state(&state, &hub, |s| s.port_error = None);
                    session(port, &cfg, gen, &live, &state, &hub, &jobs, verbose)
                }
                Err(e) => Some(e),
            };
            if let Some(e) = &error {
                if *e != last_error {
                    log(&format!("KAT500 port {}", e));
                    last_error = e.clone();
                }
            }
            set_state(&state, &hub, |s| {
                *s = TunerState { port_error: error, ..Default::default() }
            });
            // Drop commands that came in while the KAT500 was not there
            while jobs.try_recv().is_ok() {}
            // Try again in 3 s, or at once when the settings change
            for _ in 0..30 {
                if live.serial_gen() != gen {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
    });
}

/// Serial port errors in plain words.
fn port_error(port: &str, e: &str) -> String {
    let low = e.to_ascii_lowercase();
    if low.contains("access is denied") || low.contains("busy") {
        format!("{} is in use by another program", port)
    } else if low.contains("cannot find") || low.contains("no such file") {
        format!("{} not found", port)
    } else if low.contains("device") && low.contains("not") && low.contains("functioning") {
        format!("{} was unplugged", port)
    } else {
        format!("{}: {}", port, e)
    }
}

fn open(cfg: &Config) -> Result<Box<dyn SerialPort>, String> {
    serialport::new(&cfg.serial_port, cfg.baud)
        .data_bits(serialport::DataBits::Eight)
        .parity(serialport::Parity::None)
        .stop_bits(serialport::StopBits::One)
        .flow_control(serialport::FlowControl::None)
        .timeout(Duration::from_millis(20))
        .open()
        .map_err(|e| port_error(&cfg.serial_port, &e.to_string()))
}

/// Change the shared state and send the clients whatever changed.
fn set_state(state: &Mutex<TunerState>, hub: &Hub, f: impl FnOnce(&mut TunerState)) {
    let changes = {
        let mut st = state.lock().unwrap();
        let old = st.clone();
        f(&mut st);
        st.changes(&old)
    };
    if !changes.is_empty() {
        hub.broadcast(&changes);
    }
}

struct Link {
    port: Box<dyn SerialPort>,
    split: ReplySplitter,
    verbose: bool,
}

impl Link {
    fn send(&mut self, cmd: &str) -> std::io::Result<()> {
        if self.verbose {
            log(&format!("-> {}", cmd));
        }
        // The port's 20 ms timeout is for reads. A write that does not finish in time
        // (USB serial adapters can be slow to take the bytes) returns 0 or TimedOut:
        // keep going, and give up only when nothing goes out for WRITE_TIMEOUT.
        let mut rest = cmd.as_bytes();
        let mut deadline = Instant::now() + WRITE_TIMEOUT;
        while !rest.is_empty() {
            match self.port.write(rest) {
                Ok(n) if n > 0 => {
                    rest = &rest[n..];
                    deadline = Instant::now() + WRITE_TIMEOUT;
                }
                Ok(_) => {}
                Err(e)
                    if e.kind() == std::io::ErrorKind::TimedOut
                        || e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
            if !rest.is_empty() && Instant::now() >= deadline {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("could not send {} to the KAT500 for 1 s", cmd),
                ));
            }
        }
        Ok(())
    }

    /// Read replies for up to `wait` (returns early once `until` is seen, if given).
    fn read(&mut self, wait: Duration, until: Option<&Reply>) -> std::io::Result<Vec<String>> {
        let end = Instant::now() + wait;
        let mut out = Vec::new();
        let mut buf = [0u8; 256];
        while Instant::now() < end {
            match self.port.read(&mut buf) {
                Ok(0) => {}
                Ok(n) => {
                    let replies = self.split.push(&buf[..n]);
                    let done = until.is_some_and(|u| {
                        replies.iter().any(|r| &kat::parse_reply(r) == u)
                    });
                    out.extend(replies);
                    if done {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => return Err(e),
            }
        }
        if self.verbose && !out.is_empty() {
            log(&format!("<- {};", out.join(";")));
        }
        Ok(out)
    }

    /// Send ';' about every 100 ms until the KAT500 answers (it may be asleep and lose
    /// the first characters, per the Serial Command Reference).
    fn wake(&mut self) -> std::io::Result<bool> {
        for _ in 0..10 {
            self.send(kat::CMD_NULL)?;
            if !self.read(Duration::from_millis(100), Some(&Reply::Null))?.is_empty() {
                // Let a second answer arrive and drop it
                self.read(Duration::from_millis(50), None)?;
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Talk to the KAT500 until it stops answering, the port fails or the settings change.
/// Returns the port's error, if it failed.
#[allow(clippy::too_many_arguments)]
fn session(
    port: Box<dyn SerialPort>,
    cfg: &Config,
    gen: u64,
    live: &Live,
    state: &Arc<Mutex<TunerState>>,
    hub: &Hub,
    jobs: &Receiver<Job>,
    verbose: bool,
) -> Option<String> {
    let mut link = Link { port, split: ReplySplitter::default(), verbose };
    match link.wake() {
        Ok(true) => {}
        Ok(false) => {
            log(&format!(
                "KAT500 on {} does not answer at {} bit/s - check the cable, power and speed",
                cfg.serial_port, cfg.baud
            ));
            return None;
        }
        Err(e) => return Some(port_error(&cfg.serial_port, &e.to_string())),
    }

    let poll = Duration::from_millis(cfg.poll_ms);
    let mut cycle: u32 = 0;
    let mut slow_due = true;
    let mut last_reply = Instant::now();
    let mut raw_client: Option<(u64, Instant)> = None;
    let mut announced = false;

    let result: std::io::Result<()> = (|| {
        link.send(kat::POLL_ID)?;
        loop {
            let started = Instant::now();

            // Client commands first, so band / frequency changes go out at once
            while let Ok(job) = jobs.try_recv() {
                match job {
                    Job::Cmd(c) => {
                        link.send(&c)?;
                        slow_due = true;
                    }
                    Job::Raw { client, cmd } => {
                        link.send(&cmd)?;
                        raw_client = Some((client, Instant::now()));
                        slow_due = true;
                    }
                }
                // The KAT500's input buffer is small: give it a moment between commands
                thread::sleep(Duration::from_millis(15));
            }

            link.send(kat::POLL_FAST)?;
            if slow_due || cycle % SLOW_EVERY == 0 {
                link.send(kat::POLL_SLOW)?;
                slow_due = false;
            }
            cycle = cycle.wrapping_add(1);

            let wait = poll.saturating_sub(started.elapsed()).max(Duration::from_millis(40));
            let replies = link.read(wait, None)?;
            if !replies.is_empty() {
                last_reply = Instant::now();
            }

            // Replies for a server::raw client, for a second after its command
            if let Some((client, since)) = raw_client {
                if since.elapsed() < Duration::from_secs(1) {
                    let lines: Vec<String> = replies
                        .iter()
                        .map(|r| format!("server::raw::{};", r))
                        .collect();
                    hub.send_to(client, &lines);
                } else {
                    raw_client = None;
                }
            }

            set_state(state, hub, |s| {
                s.link_up = true;
                for r in &replies {
                    s.apply(&kat::parse_reply(r));
                }
            });
            if !announced {
                if let Some(st) = state.lock().ok().filter(|s| s.version.is_some()) {
                    log(&format!(
                        "KAT500 connected on {}: firmware {}, serial {}",
                        cfg.serial_port,
                        st.version.as_deref().unwrap_or("?"),
                        st.serial.as_deref().unwrap_or("?")
                    ));
                    announced = true;
                }
            }

            if last_reply.elapsed() > LINK_TIMEOUT {
                log("KAT500 stopped answering - reconnecting");
                return Ok(());
            }
            if live.serial_gen() != gen {
                log("Serial settings changed - reopening the KAT500 port");
                return Ok(());
            }
        }
    })();
    result.err().map(|e| port_error(&cfg.serial_port, &e.to_string()))
}
