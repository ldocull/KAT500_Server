//! Settings, kept in kat500_server.json (written with the defaults on first run).

use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};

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
    /// Windows: start with only the tray icon, the window hidden.
    pub start_in_tray: bool,
    /// Write the log to kat500_server.log, beside the settings file.
    pub log_to_file: bool,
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
            start_in_tray: false,
            log_to_file: false,
        }
    }
}

impl Config {
    /// Read the settings file.
    pub fn load(path: &Path) -> Result<Config, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {}", path.display(), e))?;
        let mut cfg: Config =
            serde_json::from_str(&text).map_err(|e| format!("{}: {}", path.display(), e))?;
        cfg.poll_ms = cfg.poll_ms.clamp(50, 2000);
        Ok(cfg)
    }

    /// Read the settings file, or write one with the defaults if there is none.
    pub fn load_or_create(path: &Path) -> Result<Config, String> {
        if path.exists() {
            return Config::load(path);
        }
        let cfg = Config::default();
        cfg.save(path)?;
        crate::log(&format!("Wrote default settings to {}", path.display()));
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self).unwrap();
        fs::write(path, json).map_err(|e| format!("cannot write {}: {}", path.display(), e))
    }

    /// The TCP port of `listen` ("0.0.0.0:4628" gives 4628).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn tcp_port(&self) -> Option<u16> {
        self.listen.rsplit_once(':')?.1.trim().parse().ok()
    }

    /// `listen` with its TCP port changed, keeping the address.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn listen_on_port(&self, port: u16) -> String {
        let host = match self.listen.rsplit_once(':') {
            Some((h, _)) if !h.is_empty() => h,
            _ => "0.0.0.0",
        };
        format!("{}:{}", host, port)
    }

    /// Settings that need the serial port reopened when they change.
    fn serial_key(&self) -> (&str, u32, u64) {
        (&self.serial_port, self.baud, self.poll_ms)
    }
}

/// The settings in use, shared by the threads. Changed from the window while running.
pub struct Live {
    cfg: Mutex<Config>,
    /// Goes up each time the serial settings change: the serial link reopens.
    serial_gen: AtomicU64,
    pub path: PathBuf,
    /// Why the TCP port could not be opened, if it could not.
    pub listen_error: Mutex<Option<String>>,
}

impl Live {
    pub fn new(cfg: Config, path: PathBuf) -> Live {
        Live {
            cfg: Mutex::new(cfg),
            serial_gen: AtomicU64::new(0),
            path,
            listen_error: Mutex::new(None),
        }
    }

    pub fn get(&self) -> Config {
        self.cfg.lock().unwrap().clone()
    }

    pub fn serial_gen(&self) -> u64 {
        self.serial_gen.load(Ordering::SeqCst)
    }

    /// Change the settings and save them. Only the fields the window sets are written:
    /// anything else edited by hand in the file (user, password, poll_ms) is kept there.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn update(&self, f: impl FnOnce(&mut Config)) -> Result<(), String> {
        let mut c = self.cfg.lock().unwrap();
        let old = c.clone();
        f(&mut c);
        if c.serial_key() != old.serial_key() {
            self.serial_gen.fetch_add(1, Ordering::SeqCst);
        }
        let mut file = Config::load(&self.path).unwrap_or_else(|_| c.clone());
        file.serial_port = c.serial_port.clone();
        file.baud = c.baud;
        file.listen = c.listen.clone();
        file.start_in_tray = c.start_in_tray;
        file.log_to_file = c.log_to_file;
        file.save(&self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tcp_port() {
        let mut c = Config::default();
        assert_eq!(c.tcp_port(), Some(4628));
        assert_eq!(c.listen_on_port(5000), "0.0.0.0:5000");
        c.listen = "192.168.1.5:4628".into();
        assert_eq!(c.listen_on_port(4700), "192.168.1.5:4700");
        c.listen = "[::]:4628".into();
        assert_eq!(c.tcp_port(), Some(4628));
        assert_eq!(c.listen_on_port(1), "[::]:1");
    }

    #[test]
    fn old_file_gets_defaults() {
        let c: Config = serde_json::from_str(r#"{"serial_port":"COM3"}"#).unwrap();
        assert_eq!(c.serial_port, "COM3");
        assert!(!c.log_to_file && !c.start_in_tray);
    }
}
