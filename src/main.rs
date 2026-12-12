//! KAT500 Server: runs on the computer wired to an Elecraft KAT500 tuner and serves
//! it over TCP, in the same line protocol as Elecraft's KAT500 remote server, so
//! K3_P3 Control and similar clients work with it. Unlike that server, band and
//! frequency from a client go to the KAT500 (BN / F), so it recalls its tuning
//! memory with no RF.
//!
//! On Windows it has a status and settings window, and an icon in the notification
//! area (tray), unless --console is given.

// No console window on Windows: the window and tray icon are the user interface there
#![cfg_attr(windows, windows_subsystem = "windows")]

mod config;
mod kat;
mod net;
mod proto;
mod serial;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod window;

use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

/// The log file, when logging to a file is on.
static LOG_FILE: Mutex<Option<File>> = Mutex::new(None);
static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();
/// The last lines logged, for the window.
static RECENT: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
/// Counts lines logged, so the window knows when to show new ones.
static LOG_SEQ: AtomicU64 = AtomicU64::new(0);
const RECENT_MAX: usize = 200;
/// Running with the window (no console): errors go to a message box as well.
static GUI: AtomicBool = AtomicBool::new(false);
/// A log file over this size is renamed to .old when it is opened.
const LOG_MAX: u64 = 1_000_000;

/// Print a line with the UTC time, keep it for the window, and add it to the log
/// file if logging to a file is on.
pub fn log(msg: &str) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
        % 86_400;
    let line = format!(
        "{:02}:{:02}:{:02}Z {}",
        secs / 3600,
        secs / 60 % 60,
        secs % 60,
        msg
    );
    println!("{}", line);
    if let Some(f) = LOG_FILE.lock().unwrap().as_mut() {
        let _ = writeln!(f, "{}", line);
    }
    let mut recent = RECENT.lock().unwrap();
    if recent.len() >= RECENT_MAX {
        recent.pop_front();
    }
    recent.push_back(line);
    LOG_SEQ.fetch_add(1, Ordering::SeqCst);
}

/// How many lines have been logged (changes when there is something new to show).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn log_seq() -> u64 {
    LOG_SEQ.load(Ordering::SeqCst)
}

/// The last lines logged, oldest first.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn recent_log() -> Vec<String> {
    RECENT.lock().unwrap().iter().cloned().collect()
}

/// The log file's name (kat500_server.log beside the settings).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn log_path() -> &'static Path {
    LOG_PATH.get().map(PathBuf::as_path).unwrap_or(Path::new("kat500_server.log"))
}

/// Start or stop writing the log to its file.
pub fn set_log_file(on: bool) -> Result<(), String> {
    let mut file = LOG_FILE.lock().unwrap();
    if !on {
        *file = None;
        return Ok(());
    }
    if file.is_some() {
        return Ok(());
    }
    let path = log_path();
    if fs::metadata(path).map(|m| m.len() > LOG_MAX).unwrap_or(false) {
        let _ = fs::rename(path, path.with_extension("log.old"));
    }
    let f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("Cannot write the log {}: {}", path.display(), e))?;
    *file = Some(f);
    Ok(())
}

/// Report an error that stops the server, and exit.
pub fn fatal(msg: &str) -> ! {
    eprintln!("{}", msg);
    if let Some(f) = LOG_FILE.lock().unwrap().as_mut() {
        let _ = writeln!(f, "{}", msg);
    }
    #[cfg(windows)]
    if GUI.load(Ordering::SeqCst) {
        tray::error_box(msg);
    }
    std::process::exit(1);
}

/// kat500_server.json: beside the .exe on Windows (so a shortcut or Startup entry
/// finds it whatever its start folder), in the current folder elsewhere.
fn default_config_path() -> PathBuf {
    const NAME: &str = "kat500_server.json";
    if cfg!(windows) {
        if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
            return dir.join(NAME);
        }
    }
    PathBuf::from(NAME)
}

const HELP: &str = "\
KAT500 Server - serves an Elecraft KAT500 tuner over TCP

Usage: kat500_server [options]

  --config <file>   settings file (default kat500_server.json, beside the .exe on
                    Windows, in the current folder elsewhere; written with the
                    defaults if it does not exist)
  --console         Windows: log to a console window instead of showing the
                    window and tray icon
  --list-ports      list the serial ports and exit
  --verbose         log every command sent to and reply from the KAT500
  --help            show this help
  --version         show the version
";

fn main() {
    // Started from a terminal: print there (--help, --list-ports, errors, --console)
    #[cfg(windows)]
    let have_console = tray::attach_console();
    let mut config_path: Option<PathBuf> = None;
    let mut console = !cfg!(windows);
    let mut verbose = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" | "-c" => match args.next() {
                Some(p) => config_path = Some(PathBuf::from(p)),
                None => fatal("--config needs a file name"),
            },
            "--console" => console = true,
            "--list-ports" | "-l" => {
                list_ports();
                return;
            }
            "--verbose" | "-v" => verbose = true,
            "--help" | "-h" => {
                print!("{}", HELP);
                return;
            }
            "--version" | "-V" => {
                println!("kat500_server {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            other => fatal(&format!("Unknown option {}\n\n{}", other, HELP)),
        }
    }
    let config_path = config_path.unwrap_or_else(default_config_path);
    let _ = LOG_PATH.set(config_path.with_extension("log"));

    if console {
        #[cfg(windows)]
        if !have_console {
            tray::new_console();
        }
    } else {
        GUI.store(true, Ordering::SeqCst);
    }

    let cfg = match config::Config::load_or_create(&config_path) {
        Ok(c) => c,
        Err(e) => fatal(&format!("Settings: {}", e)),
    };
    if cfg.log_to_file {
        if let Err(e) = set_log_file(true) {
            fatal(&e);
        }
    }
    log(&format!(
        "KAT500 Server {}: KAT500 on {} at {} bit/s, settings in {}",
        env!("CARGO_PKG_VERSION"),
        cfg.serial_port,
        cfg.baud,
        config_path.display()
    ));
    if cfg.password.is_empty() {
        log("No password set: any client on the network can control the tuner");
    }

    let live = Arc::new(config::Live::new(cfg.clone(), config_path));
    let state = Arc::new(Mutex::new(proto::TunerState::default()));
    let hub = Arc::new(net::Hub::default());
    let (tx, rx) = mpsc::channel();
    // New listeners, when the TCP port is changed in the window
    #[cfg_attr(not(windows), allow(unused_variables))]
    let (new_listener, replace) = mpsc::channel();
    let listener = match net::listen(&cfg.listen) {
        Ok(l) => Some(l),
        Err(e) if console => fatal(&format!(
            "Cannot listen on {}: {}\n(Is KAT500 Server already running?)",
            cfg.listen, e
        )),
        // With the window: say so there, and let a new TCP port be chosen
        Err(e) => {
            let msg = format!("{} (is KAT500 Server already running?)", e);
            log(&format!("Cannot listen on {}: {}", cfg.listen, msg));
            *live.listen_error.lock().unwrap() = Some(msg);
            None
        }
    };
    serial::spawn(live.clone(), state.clone(), hub.clone(), rx, verbose);

    if console {
        net::serve(listener, live, hub, state, tx, replace);
        return;
    }
    // Window and tray: the server runs in the background, the window on this thread
    {
        let (live, hub, state) = (live.clone(), hub.clone(), state.clone());
        thread::spawn(move || net::serve(listener, live, hub, state, tx, replace));
    }
    #[cfg(windows)]
    tray::run(window::Shared { state, hub, live, new_listener });
}

fn list_ports() {
    match serialport::available_ports() {
        Ok(ports) if ports.is_empty() => println!("No serial ports found"),
        Ok(ports) => {
            for p in ports {
                let what = match p.port_type {
                    serialport::SerialPortType::UsbPort(u) => format!(
                        "USB {:04x}:{:04x} {}",
                        u.vid,
                        u.pid,
                        u.product.unwrap_or_default()
                    ),
                    serialport::SerialPortType::PciPort => "PCI".into(),
                    serialport::SerialPortType::BluetoothPort => "Bluetooth".into(),
                    serialport::SerialPortType::Unknown => String::new(),
                };
                println!("{}  {}", p.port_name, what);
            }
        }
        Err(e) => println!("Cannot list serial ports: {}", e),
    }
}
