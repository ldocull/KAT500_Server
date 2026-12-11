//! KAT500 Server: runs on the computer wired to an Elecraft KAT500 tuner and serves
//! it over TCP, in the same line protocol as Elecraft's KAT500 remote server, so
//! K3_P3 Control and similar clients work with it. Unlike that server, band and
//! frequency from a client go to the KAT500 (BN / F), so it recalls its tuning
//! memory with no RF.

mod config;
mod kat;
mod net;
mod proto;
mod serial;

use std::{
    path::PathBuf,
    sync::{mpsc, Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

/// Print a line with the UTC time.
pub fn log(msg: &str) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
        % 86_400;
    println!(
        "{:02}:{:02}:{:02}Z {}",
        secs / 3600,
        secs / 60 % 60,
        secs % 60,
        msg
    );
}

const HELP: &str = "\
KAT500 Server - serves an Elecraft KAT500 tuner over TCP

Usage: kat500_server [options]

  --config <file>   settings file (default kat500_server.json in the current folder;
                    written with the defaults if it does not exist)
  --list-ports      list the serial ports and exit
  --verbose         log every command sent to and reply from the KAT500
  --help            show this help
  --version         show the version
";

fn main() {
    let mut config_path = PathBuf::from("kat500_server.json");
    let mut verbose = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" | "-c" => match args.next() {
                Some(p) => config_path = PathBuf::from(p),
                None => {
                    eprintln!("--config needs a file name");
                    std::process::exit(2);
                }
            },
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
            other => {
                eprintln!("Unknown option {}\n\n{}", other, HELP);
                std::process::exit(2);
            }
        }
    }

    let cfg = match config::Config::load_or_create(&config_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Settings: {}", e);
            std::process::exit(1);
        }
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
    serial::spawn(cfg.clone(), state.clone(), hub.clone(), rx, verbose);
    if let Err(e) = net::serve(&cfg, hub, state, tx) {
        eprintln!("Cannot listen on {}: {}", cfg.listen, e);
        std::process::exit(1);
    }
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
