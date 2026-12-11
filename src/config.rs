//! Settings, kept in kat500_server.json (written with the defaults on first run).

use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    /// KAT500 serial port: "COM3" on Windows, "/dev/ttyUSB0" on Linux.
    pub serial_port: String,
    /// KAT500 serial speed: 4800, 9600, 19200 or 38400 (the KAT500's default).
    pub baud: u32,
    /// Address and TCP port to listen on. 0.0.0.0 = every network interface.
    pub listen: String,
    /// Login clients must send (server::login::<user>::<password>).
    /// An empty password lets any client in without logging in.
    pub user: String,
    pub password: String,
    /// How often the KAT500 is polled for SWR and tune state, in milliseconds.
    pub poll_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            serial_port: if cfg!(windows) { "COM1" } else { "/dev/ttyUSB0" }.to_string(),
            baud: 38400,
            listen: "0.0.0.0:4628".to_string(),
            user: "admin".to_string(),
            password: "admin".to_string(),
            poll_ms: 200,
        }
    }
}

impl Config {
    /// Read the settings file, or write one with the defaults if there is none.
    pub fn load_or_create(path: &Path) -> Result<Config, String> {
        match fs::read_to_string(path) {
            Ok(text) => {
                let mut cfg: Config = serde_json::from_str(&text)
                    .map_err(|e| format!("{}: {}", path.display(), e))?;
                cfg.poll_ms = cfg.poll_ms.clamp(50, 2000);
                Ok(cfg)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let cfg = Config::default();
                let json = serde_json::to_string_pretty(&cfg).unwrap();
                fs::write(path, json)
                    .map_err(|e| format!("cannot write {}: {}", path.display(), e))?;
                crate::log(&format!(
                    "Wrote default settings to {} - set serial_port there",
                    path.display()
                ));
                Ok(cfg)
            }
            Err(e) => Err(format!("{}: {}", path.display(), e)),
        }
    }
}
