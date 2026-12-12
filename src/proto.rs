//! The TCP line protocol: "group::kind::name::value" lines, one per '\n'.
//! The same form as Elecraft's KAT500 remote server, so K3_P3 Control connects unchanged.
//!
//! Client -> server
//!   server::login::<user>::<password>       must be first when a password is set
//!   tuner::dropdown::Mode::Auto|Manual|Bypass
//!   tuner::dropdown::Antenna::One|Two|Three
//!   tuner::button::Tune::1                   (0 cancels a tune)
//!   tuner::button::ClearFault::1
//!   tuner::meter::Band::40m                  -> BN03;   (band recall, no RF)
//!   tuner::meter::Frequency::7074            -> F 7074; (memory recall, no RF)
//!   server::raw::<KAT500 commands>           sent as is, e.g. server::raw::BN03;
//!   server::status                           resend every value
//!
//! Server -> client (on connect, then whenever a value changes)
//!   tuner::meter::VSWR::1.23
//!   tuner::led::Tune::1|0
//!   tuner::dropdown::Mode::Auto|Manual|Bypass
//!   tuner::dropdown::Antenna::One|Two|Three
//!   tuner::meter::Band::40m
//!   tuner::meter::Frequency::7074
//!   tuner::led::Fault::1|0  and  tuner::meter::Fault::<text>
//!   server::link::Connected|Disconnected     (the serial link to the KAT500)
//!   server::raw::<reply>                     replies to server::raw commands

use crate::kat::{self, Mode};

#[derive(Debug, PartialEq)]
pub enum ClientCmd {
    Login { user: String, pass: String },
    Mode(Mode),
    Antenna(u8),
    Tune(bool),
    ClearFault,
    Band(u8),
    Freq(u32),
    Raw(String),
    Status,
}

pub fn parse_client_line(line: &str) -> Option<ClientCmd> {
    let parts: Vec<&str> = line.trim().splitn(4, "::").collect();
    match parts.as_slice() {
        ["server", "login", user, pass] => Some(ClientCmd::Login {
            user: user.to_string(),
            pass: pass.to_string(),
        }),
        ["server", "raw", cmd] => {
            let c = cmd.trim();
            (!c.is_empty()).then(|| ClientCmd::Raw(c.to_string()))
        }
        ["server", "status"] => Some(ClientCmd::Status),
        ["tuner", _, name, value] => {
            let v = value.trim();
            match name.to_ascii_lowercase().as_str() {
                "mode" => Mode::from_name(v).map(ClientCmd::Mode),
                "antenna" => kat::antenna_number(v).map(ClientCmd::Antenna),
                "tune" => Some(ClientCmd::Tune(is_on(v))),
                "clearfault" => is_on(v).then_some(ClientCmd::ClearFault),
                "band" => kat::band_number(v).map(ClientCmd::Band),
                "frequency" | "freq" => v
                    .parse::<f64>()
                    .ok()
                    .filter(|&k| (1000.0..=60000.0).contains(&k))
                    .map(|k| ClientCmd::Freq(k.round() as u32)),
                _ => None,
            }
        }
        _ => None,
    }
}

fn is_on(v: &str) -> bool {
    v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("on")
}

/// What the server knows about the KAT500.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TunerState {
    pub link_up: bool,
    pub vswr: Option<f32>,
    pub tuning: bool,
    pub mode: Option<Mode>,
    pub antenna: Option<u8>,
    pub band: Option<u8>,
    pub freq_khz: Option<u32>,
    pub fault: Option<u8>,
    pub version: Option<String>,
    pub serial: Option<String>,
    /// Why the serial port cannot be used (not found, in use, unplugged), for the
    /// window. None while it is open, even if the KAT500 does not answer.
    pub port_error: Option<String>,
}

impl TunerState {
    /// Every value as (key, line). Lines whose key is the same are compared to find changes.
    pub fn lines(&self) -> Vec<(&'static str, String)> {
        let mut out = vec![(
            "link",
            format!(
                "server::link::{}",
                if self.link_up { "Connected" } else { "Disconnected" }
            ),
        )];
        if let Some(v) = self.vswr {
            out.push(("vswr", format!("tuner::meter::VSWR::{:.2}", v)));
        }
        out.push((
            "tune",
            format!("tuner::led::Tune::{}", if self.tuning { 1 } else { 0 }),
        ));
        if let Some(m) = self.mode {
            out.push(("mode", format!("tuner::dropdown::Mode::{}", m.name())));
        }
        if let Some(a) = self.antenna {
            if let Some(n) = kat::ANTENNAS.get(a as usize - 1) {
                out.push(("antenna", format!("tuner::dropdown::Antenna::{}", n)));
            }
        }
        if let Some(b) = self.band.and_then(|b| kat::BANDS.get(b as usize)) {
            out.push(("band", format!("tuner::meter::Band::{}", b)));
        }
        if let Some(f) = self.freq_khz {
            out.push(("freq", format!("tuner::meter::Frequency::{}", f)));
        }
        if let Some(f) = self.fault {
            out.push((
                "fault_led",
                format!("tuner::led::Fault::{}", if f != 0 { 1 } else { 0 }),
            ));
            out.push(("fault", format!("tuner::meter::Fault::{}", kat::fault_text(f))));
        }
        out
    }

    /// Lines in `self` that are new or different from `old`.
    pub fn changes(&self, old: &TunerState) -> Vec<String> {
        let before = old.lines();
        self.lines()
            .into_iter()
            .filter(|(k, l)| !before.iter().any(|(bk, bl)| bk == k && bl == l))
            .map(|(_, l)| l)
            .collect()
    }

    /// Fold one KAT500 reply into the state.
    pub fn apply(&mut self, reply: &kat::Reply) {
        use kat::Reply as R;
        match reply {
            R::Vswr(v) => self.vswr = Some(*v),
            R::Tuning(t) => self.tuning = *t,
            R::TuneDone => self.tuning = false,
            R::Mode(m) => self.mode = Some(*m),
            R::Antenna(a) => self.antenna = Some(*a),
            R::Band(b) => self.band = Some(*b),
            R::Freq(f) => self.freq_khz = (*f > 0).then_some(*f),
            R::Fault(f) => self.fault = Some(*f),
            R::Version(v) => self.version = Some(v.clone()),
            R::Serial(s) => self.serial = Some(s.clone()),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_lines() {
        assert_eq!(
            parse_client_line("server::login::admin::admin\n"),
            Some(ClientCmd::Login { user: "admin".into(), pass: "admin".into() })
        );
        assert_eq!(
            parse_client_line("tuner::dropdown::Mode::Bypass"),
            Some(ClientCmd::Mode(Mode::Bypass))
        );
        assert_eq!(
            parse_client_line("tuner::dropdown::Antenna::Three"),
            Some(ClientCmd::Antenna(3))
        );
        assert_eq!(parse_client_line("tuner::button::Tune::1"), Some(ClientCmd::Tune(true)));
        assert_eq!(parse_client_line("tuner::meter::Band::40m"), Some(ClientCmd::Band(3)));
        assert_eq!(
            parse_client_line("tuner::meter::Frequency::14074"),
            Some(ClientCmd::Freq(14074))
        );
        assert_eq!(parse_client_line("tuner::meter::Frequency::99"), None);
        assert_eq!(
            parse_client_line("server::raw::BN03;"),
            Some(ClientCmd::Raw("BN03;".into()))
        );
        assert_eq!(parse_client_line("tuner::meter::VSWR::1.2"), None);
        assert_eq!(parse_client_line("garbage"), None);
    }

    #[test]
    fn state_changes() {
        let old = TunerState::default();
        let mut new = old.clone();
        new.link_up = true;
        new.band = Some(3);
        new.freq_khz = Some(7074);
        new.antenna = Some(2);
        new.vswr = Some(1.234);
        let ch = new.changes(&old);
        assert!(ch.contains(&"server::link::Connected".to_string()));
        assert!(ch.contains(&"tuner::meter::Band::40m".to_string()));
        assert!(ch.contains(&"tuner::meter::Frequency::7074".to_string()));
        assert!(ch.contains(&"tuner::dropdown::Antenna::Two".to_string()));
        assert!(ch.contains(&"tuner::meter::VSWR::1.23".to_string()));
        assert!(!ch.iter().any(|l| l.contains("Tune")));
        assert!(new.changes(&new).is_empty());
    }
}
