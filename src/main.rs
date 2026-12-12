//! KAT500 Server: runs on the computer wired to an Elecraft KAT500 tuner and serves
//! it over TCP, in the same line protocol as Elecraft's KAT500 remote server, so
//! K3_P3 Control and similar clients work with it. Unlike that server, band and
//! frequency from a client go to the KAT500 (BN / F), so it recalls its tuning
//! memory with no RF.
//!
//! On Windows it runs in the notification area (tray) unless --console is given.

// No console window on Windows: the tray icon is the user interface there
#![cfg_attr(windows, windows_subsystem = "windows")]

mod config;
mod kat;
mod net;
mod proto;
mod serial;
#[cfg(windows)]
mod tray;

use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

/// The log file, when running in the tray (no console to print to).
static LOG_FILE: OnceLock<Mutex<File>> = OnceLock::new();
/// Running in the tray: errors go to a message box as well.
static IN_TRAY: AtomicBool = AtomicBool::new(false);
/// A log file over this size is renamed to .old at start.
const LOG_MAX: u64 = 1_000_000;

/// Print a line with the UTC time, and add it to the log file if there is one.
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
    if let Some(f) = LOG_FILE.get() {
        let _ = writeln!(f.lock().unwrap(), "{}", line);
    }
}

/// Report an error that stops the server, and exit.
pub fn fatal(msg: &str) -> ! {
    eprintln!("{}", msg);
    if let Some(f) = LOG_FILE.get() {
        let _ = writeln!(f.lock().unwrap(), "{}", msg);
    }
    #[cfg(windows)]
    if IN_TRAY.load(Ordering::SeqCst) {
        tray::error_box(msg);
    }
    std::process::exit(1);
}

fn open_log_file(path: &Path) {
    if fs::metadata(path).map(|m| m.len() > LOG_MAX).unwrap_or(false) {
        let _ = fs::rename(path, path.with_extension("log.old"));
    }
    match OpenOptions::new().create(true).append(true).open(path) {
        Ok(f) => {
            let _ = LOG_FILE.set(Mutex::new(f));
        }
        Err(e) => fatal(&format!("Cannot write the log {}: {}", path.display(), e)),
    }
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
  --console         Windows: log to a console window instead of running in the
                    tray (the tray keeps its log in kat500_server.log)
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
    let log_path = config_path.with_extension("log");

    if console {
        #[cfg(windows)]
        if !have_console {
            tray::new_console();
        }
    } else {
        IN_TRAY.store(true, Ordering::SeqCst);
        open_log_file(&log_path);
    }

    let cfg = match config::Config::load_or_create(&config_path) {
        Ok(c) => c,
        Err(e) => fatal(&format!("Settings: {}", e)),
    };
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

    let state = Arc::new(Mutex::new(proto::TunerState::default()));
    let hub = Arc::new(net::Hub::default());
    let (tx, rx) = mpsc::channel();
    let listener = match net::listen(&cfg) {
        Ok(l) => l,
        Err(e) => fatal(&format!(
            "Cannot listen on {}: {}\n(Is KAT500 Server already running?)",
            cfg.listen, e
        )),
    };
    serial::spawn(cfg.clone(), state.clone(), hub.clone(), rx, verbose);

    if console {
        net::serve(listener, &cfg, hub, state, tx);
        return;
    }
    // Tray: the server runs in the background, the icon on this thread
    {
        let (cfg, hub, state) = (cfg.clone(), hub.clone(), state.clone());
        thread::spawn(move || net::serve(listener, &cfg, hub, state, tx));
    }
    #[cfg(windows)]
    tray::run(state, hub, &cfg.serial_port, &config_path, &log_path);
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
