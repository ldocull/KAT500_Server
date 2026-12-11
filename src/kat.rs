//! The KAT500 serial protocol: building commands and reading replies.
//!
//! From Elecraft's "KAT500 Serial Command Reference" (firmware 02.12). Commands are
//! ASCII, end with ';', and most SETs give no reply. Replies are read by their prefix,
//! not matched to a request, so a reply that arrives late still lands in the state.

/// KAT500 band numbers (BN) and the names clients use for them.
pub const BANDS: [&str; 11] = [
    "160m", "80m", "60m", "40m", "30m", "20m", "17m", "15m", "12m", "10m", "6m",
];

/// KAT500 antenna numbers and the names clients use for them.
pub const ANTENNAS: [&str; 3] = ["One", "Two", "Three"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Auto,
    Manual,
    Bypass,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Auto => "Auto",
            Mode::Manual => "Manual",
            Mode::Bypass => "Bypass",
        }
    }

    pub fn from_name(s: &str) -> Option<Mode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "a" => Some(Mode::Auto),
            "manual" | "man" | "m" => Some(Mode::Manual),
            "bypass" | "byp" | "b" => Some(Mode::Bypass),
            _ => None,
        }
    }

    fn letter(self) -> char {
        match self {
            Mode::Auto => 'A',
            Mode::Manual => 'M',
            Mode::Bypass => 'B',
        }
    }
}

/// Band number for a band name: "40m", "40 M", "40" all give 3.
pub fn band_number(name: &str) -> Option<u8> {
    let n: String = name
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    let n = n.trim_end_matches('m');
    BANDS
        .iter()
        .position(|b| b.trim_end_matches('m') == n)
        .map(|i| i as u8)
}

/// Antenna number (1-3) for "One", "two", "3" and the like.
pub fn antenna_number(name: &str) -> Option<u8> {
    let n = name.trim();
    if let Ok(v) = n.parse::<u8>() {
        return (1..=3).contains(&v).then_some(v);
    }
    ANTENNAS
        .iter()
        .position(|a| a.eq_ignore_ascii_case(n))
        .map(|i| i as u8 + 1)
}

// ---- Commands ----

/// Band select: switches the ATU to the band (last-used / preferred antenna).
pub fn cmd_band(band: u8) -> String {
    format!("BN{:02};", band)
}

/// Frequency (kHz): changes band if needed and recalls the stored settings for
/// that frequency, without transmitting. Ignored while tuning.
pub fn cmd_freq(khz: u32) -> String {
    format!("F {};", khz)
}

pub fn cmd_antenna(ant: u8) -> String {
    format!("AN{};", ant)
}

pub fn cmd_mode(mode: Mode) -> String {
    format!("MD{};", mode.letter())
}

/// Full search tune (same as the front-panel TUNE). The KAT500 answers FT; when done.
pub const CMD_TUNE: &str = "T;";
/// Cancel a full search tune.
pub const CMD_CANCEL_TUNE: &str = "CT;";
/// Clear the fault LED.
pub const CMD_CLEAR_FAULT: &str = "FLTC;";
/// Wake-up / sync: the KAT500 answers ';'.
pub const CMD_NULL: &str = ";";

/// Fast poll (every cycle): SWR and tune state.
pub const POLL_FAST: &str = "VSWR;TP;";
/// Slow poll: mode, antenna, band, frequency, fault. Short enough for the
/// KAT500's 64-byte input buffer together with the fast poll.
pub const POLL_SLOW: &str = "MD;AN;BN;F;FLT;";
/// Asked once after connecting.
pub const POLL_ID: &str = "RV;SN;";

// ---- Replies ----

#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    /// Reply to ';'
    Null,
    Vswr(f32),
    BypassVswr(f32),
    Tuning(bool),
    /// FT; : a tune finished
    TuneDone,
    Mode(Mode),
    Antenna(u8),
    Band(u8),
    /// Current ATU frequency, kHz
    Freq(u32),
    Fault(u8),
    Bypassed(bool),
    Power(bool),
    Version(String),
    Serial(String),
    Other(String),
}

/// Read one reply, without its ';'.
pub fn parse_reply(raw: &str) -> Reply {
    let s = raw.trim();
    let num = |t: &str| t.trim().parse::<f32>().ok();
    let other = || Reply::Other(s.to_string());
    if s.is_empty() {
        return Reply::Null;
    }
    let up = s.to_ascii_uppercase();
    // Longer prefixes first: VSWRB / VSWR, FLT / FT / FC / FX / FY / F
    if let Some(v) = up.strip_prefix("VSWRB") {
        return num(v).map(Reply::BypassVswr).unwrap_or_else(other);
    }
    if let Some(v) = up.strip_prefix("VSWR") {
        return num(v).map(Reply::Vswr).unwrap_or_else(other);
    }
    if let Some(v) = up.strip_prefix("FLT") {
        return v.trim().parse().map(Reply::Fault).unwrap_or_else(|_| other());
    }
    if up == "FT" {
        return Reply::TuneDone;
    }
    if up.starts_with("FC") || up.starts_with("FX") || up.starts_with("FY") {
        return other();
    }
    if let Some(v) = up.strip_prefix('F') {
        return v.trim().parse().map(Reply::Freq).unwrap_or_else(|_| other());
    }
    if let Some(v) = up.strip_prefix("TP") {
        return match v {
            "1" => Reply::Tuning(true),
            "0" => Reply::Tuning(false),
            _ => other(),
        };
    }
    if let Some(v) = up.strip_prefix("MD") {
        return Mode::from_name(v).map(Reply::Mode).unwrap_or_else(other);
    }
    if let Some(v) = up.strip_prefix("AN") {
        return match v.parse::<u8>() {
            Ok(a @ 1..=3) => Reply::Antenna(a),
            _ => other(),
        };
    }
    if let Some(v) = up.strip_prefix("BN") {
        return match v.parse::<u8>() {
            Ok(b) if (b as usize) < BANDS.len() => Reply::Band(b),
            _ => other(),
        };
    }
    if let Some(v) = up.strip_prefix("BYP") {
        return match v {
            "B" => Reply::Bypassed(true),
            "N" => Reply::Bypassed(false),
            _ => other(),
        };
    }
    if let Some(v) = up.strip_prefix("PS") {
        return match v {
            "1" => Reply::Power(true),
            "0" => Reply::Power(false),
            _ => other(),
        };
    }
    if let Some(v) = up.strip_prefix("RV") {
        return Reply::Version(v.trim().to_string());
    }
    if let Some(v) = up.strip_prefix("SN") {
        return Reply::Serial(v.trim().to_string());
    }
    other()
}

/// Splits serial input into replies at each ';'. Keeps a partial reply for the next read.
#[derive(Default)]
pub struct ReplySplitter {
    buf: String,
}

impl ReplySplitter {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        // Printable ASCII only; drop anything else (noise at power-up, wrong speed)
        for &b in bytes {
            if b == b';' || (0x20..0x7f).contains(&b) {
                self.buf.push(b as char);
            }
        }
        let mut out = Vec::new();
        while let Some(i) = self.buf.find(';') {
            out.push(self.buf[..i].to_string());
            self.buf.drain(..=i);
        }
        if self.buf.len() > 256 {
            self.buf.clear();
        }
        out
    }
}

/// Fault code as text.
pub fn fault_text(code: u8) -> &'static str {
    match code {
        0 => "None",
        1 => "No match",
        2 => "Power too high for SWR",
        3 => "Power above relay switch limit",
        4 => "SWR above amp key interrupt",
        _ => "Unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands() {
        assert_eq!(cmd_band(3), "BN03;");
        assert_eq!(cmd_band(10), "BN10;");
        assert_eq!(cmd_freq(7074), "F 7074;");
        assert_eq!(cmd_antenna(2), "AN2;");
        assert_eq!(cmd_mode(Mode::Bypass), "MDB;");
        assert!(POLL_FAST.len() + POLL_SLOW.len() < 64);
    }

    #[test]
    fn names() {
        assert_eq!(band_number("40m"), Some(3));
        assert_eq!(band_number("40 M"), Some(3));
        assert_eq!(band_number("160m"), Some(0));
        assert_eq!(band_number("6m"), Some(10));
        assert_eq!(band_number("60m"), Some(2));
        assert_eq!(band_number("2m"), None);
        assert_eq!(antenna_number("Two"), Some(2));
        assert_eq!(antenna_number("three"), Some(3));
        assert_eq!(antenna_number("1"), Some(1));
        assert_eq!(antenna_number("4"), None);
        assert_eq!(Mode::from_name("Manual"), Some(Mode::Manual));
    }

    #[test]
    fn replies() {
        assert_eq!(parse_reply(""), Reply::Null);
        assert_eq!(parse_reply("VSWR 1.23"), Reply::Vswr(1.23));
        assert_eq!(parse_reply("VSWRB 2.50"), Reply::BypassVswr(2.5));
        assert_eq!(parse_reply("F 14074"), Reply::Freq(14074));
        assert_eq!(parse_reply("F7074"), Reply::Freq(7074));
        assert_eq!(parse_reply("FT"), Reply::TuneDone);
        assert_eq!(parse_reply("FLT1"), Reply::Fault(1));
        assert!(matches!(parse_reply("FC 7072"), Reply::Other(_)));
        assert!(matches!(parse_reply("FY 14000-14019"), Reply::Other(_)));
        assert_eq!(parse_reply("TP1"), Reply::Tuning(true));
        assert_eq!(parse_reply("MDA"), Reply::Mode(Mode::Auto));
        assert_eq!(parse_reply("AN3"), Reply::Antenna(3));
        assert_eq!(parse_reply("BN05"), Reply::Band(5));
        assert_eq!(parse_reply("BYPB"), Reply::Bypassed(true));
        assert_eq!(parse_reply("RV02.12"), Reply::Version("02.12".into()));
        assert_eq!(parse_reply("SN 1234"), Reply::Serial("1234".into()));
    }

    #[test]
    fn splitter() {
        let mut s = ReplySplitter::default();
        assert_eq!(s.push(b"VSWR 1.0"), Vec::<String>::new());
        assert_eq!(s.push(b"5;TP0;AN"), vec!["VSWR 1.05", "TP0"]);
        assert_eq!(s.push(b"2;\x00;"), vec!["AN2", ""]);
    }
}
