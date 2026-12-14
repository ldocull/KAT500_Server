//! Windows: the status and settings window. Shows whether the KAT500 is connected,
//! what it is set to and the recent log; sets the COM port, speed and TCP port.
//! Closing or minimizing it leaves the server running in the tray.

use crate::{
    config::Live,
    kat, log,
    net::{self, Hub},
    proto::TunerState,
    tray::{self, wide},
};
use std::{
    cell::Cell,
    net::TcpListener,
    ptr::{null, null_mut},
    sync::{mpsc::Sender, Arc, Mutex},
};
use windows_sys::{
    core::PCWSTR,
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            CreateFontIndirectW, CreateSolidBrush, GetDC, GetDeviceCaps, GetSysColor,
            GetSysColorBrush, InvalidateRect, ReleaseDC, SetBkColor, SetTextColor, COLOR_BTNFACE,
            COLOR_WINDOW, COLOR_WINDOWTEXT, HBRUSH, HDC, HFONT, LOGPIXELSY,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{BST_CHECKED, BST_UNCHECKED, EM_SETLIMITTEXT},
            WindowsAndMessaging::*,
        },
    },
};

/// What the window needs from the server.
pub struct Shared {
    pub state: Arc<Mutex<TunerState>>,
    pub hub: Arc<Hub>,
    pub live: Arc<Live>,
    /// A new listener for the network thread, when the TCP port changes.
    pub new_listener: Sender<TcpListener>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    Connected,
    Waiting,
    NotConnected,
}

// Value rows
const FIRMWARE: usize = 0;
const SERIAL_NO: usize = 1;
const BAND: usize = 2;
const FREQ: usize = 3;
const ANTENNA: usize = 4;
const MODE: usize = 5;
const SWR: usize = 6;
const FAULT: usize = 7;
const SERVER: usize = 8;

// Control ids
const ID_PORT: i32 = 101;
const ID_APPLY: i32 = 104;
const ID_IN_TRAY: i32 = 105;
const ID_LOG_FILE: i32 = 106;
const ID_OPEN_LOG: i32 = 107;
const ID_HIDE: i32 = 108;
const ID_QUIT: i32 = 109;

// Static control styles (System::SystemServices in windows-sys)
const SS_LEFT: u32 = 0;
const SS_CENTER: u32 = 1;
const SS_NOPREFIX: u32 = 0x80;
const SS_CENTERIMAGE: u32 = 0x200;
const SS_ENDELLIPSIS: u32 = 0x4000;

const BAUDS: [&str; 4] = ["4800", "9600", "19200", "38400"];

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}
const GREEN: COLORREF = rgb(0x2e, 0x7d, 0x32);
const YELLOW: COLORREF = rgb(0xff, 0xd5, 0x4f);
const RED: COLORREF = rgb(0xc6, 0x28, 0x28);
const WHITE: COLORREF = rgb(0xff, 0xff, 0xff);
const BLACK: COLORREF = rgb(0, 0, 0);

pub struct Ui {
    pub hwnd: HWND,
    pub shared: Shared,
    banner: HWND,
    values: [HWND; 9],
    port: HWND,
    baud: HWND,
    tcp: HWND,
    in_tray: HWND,
    log_file: HWND,
    activity: HWND,
    brushes: [HBRUSH; 3],
    level: Cell<Level>,
    server_error: Cell<bool>,
    log_seq: Cell<u64>,
    has_tray: Cell<bool>,
}

thread_local! {
    /// The window, for its window procedure (it lives as long as the program).
    static UI: Cell<Option<&'static Ui>> = const { Cell::new(None) };
}

/// Create the window, hidden. None if there is no desktop to put it on.
pub fn create(shared: Shared) -> Option<&'static Ui> {
    unsafe {
        let hinst = GetModuleHandleW(null());
        let class = wide("KAT500ServerWindow");
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            // Resource 1 is the WR9R icon that build.rs puts in the .exe
            hIcon: LoadIconW(hinst, 1 as PCWSTR),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_BTNFACE + 1) as usize as HBRUSH,
            lpszMenuName: null(),
            lpszClassName: class.as_ptr(),
        };
        if RegisterClassW(&wc) == 0 {
            return None;
        }

        // Sizes below are at 96 dpi
        let dc = GetDC(null_mut());
        let dpi = GetDeviceCaps(dc, LOGPIXELSY as _).max(96);
        ReleaseDC(null_mut(), dc);
        let px = |v: i32| v * dpi / 96;

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut r = RECT { left: 0, top: 0, right: px(440), bottom: px(556) };
        AdjustWindowRectEx(&mut r, style, 0, 0);
        let title = wide(&format!("WR9R KAT500 Server V{}", env!("CARGO_PKG_VERSION")));
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            r.right - r.left,
            r.bottom - r.top,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );
        if hwnd.is_null() {
            return None;
        }

        // The system's dialog font; bold for values, larger and bold for the banner
        let mut ncm: NONCLIENTMETRICSW = std::mem::zeroed();
        ncm.cbSize = std::mem::size_of::<NONCLIENTMETRICSW>() as u32;
        SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, ncm.cbSize, &mut ncm as *mut _ as _, 0);
        let mut lf = ncm.lfMessageFont;
        let font = CreateFontIndirectW(&lf);
        lf.lfWeight = 700;
        let bold = CreateFontIndirectW(&lf);
        lf.lfHeight = lf.lfHeight * 4 / 3;
        let big = CreateFontIndirectW(&lf);

        let add = |class: &str, text: &str, style: u32, ex: u32, (x, y, w, h): (i32, i32, i32, i32), id: i32, f: HFONT| {
            let c = CreateWindowExW(
                ex,
                wide(class).as_ptr(),
                wide(text).as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                px(x),
                px(y),
                px(w),
                px(h),
                hwnd,
                id as isize as HMENU,
                hinst,
                null(),
            );
            SendMessageW(c, WM_SETFONT, f as WPARAM, 1);
            c
        };
        let label = |text: &str, x: i32, y: i32, w: i32| {
            add("STATIC", text, SS_LEFT | SS_NOPREFIX, 0, (x, y, w, 20), 0, font)
        };
        let value = |x: i32, y: i32, w: i32| {
            add("STATIC", "-", SS_LEFT | SS_NOPREFIX | SS_ENDELLIPSIS, 0, (x, y, w, 20), 0, bold)
        };
        let group = |text: &str, y: i32, h: i32| {
            add("BUTTON", text, BS_GROUPBOX as u32, 0, (10, y, 420, h), 0, font)
        };

        let banner = add(
            "STATIC",
            "",
            SS_CENTER | SS_CENTERIMAGE | SS_NOPREFIX | SS_ENDELLIPSIS,
            0,
            (10, 10, 420, 40),
            0,
            big,
        );

        group("KAT500", 58, 148);
        let rows = [
            ("Firmware", "Serial no."),
            ("Band", "Frequency"),
            ("Antenna", "Mode"),
            ("SWR", "Fault"),
        ];
        let mut values = [null_mut(); 9];
        for (i, (left, right)) in rows.iter().enumerate() {
            let y = 80 + 24 * i as i32;
            label(left, 24, y, 74);
            values[2 * i] = value(100, y, 116);
            label(right, 222, y, 74);
            values[2 * i + 1] = value(298, y, 124);
        }
        label("Server", 24, 176, 74);
        values[SERVER] = value(100, 176, 322);

        let cfg = shared.live.get();
        group("Settings", 214, 116);
        label("KAT500 port", 24, 239, 74);
        let port = add(
            "COMBOBOX",
            "",
            (CBS_DROPDOWN | CBS_AUTOHSCROLL) as u32 | WS_TABSTOP | WS_VSCROLL,
            0,
            (100, 236, 110, 200),
            ID_PORT,
            font,
        );
        fill_ports(port, &cfg.serial_port);
        label("Baud", 222, 239, 74);
        let baud = add(
            "COMBOBOX",
            "",
            CBS_DROPDOWNLIST as u32 | WS_TABSTOP | WS_VSCROLL,
            0,
            (298, 236, 90, 200),
            0,
            font,
        );
        let current_baud = cfg.baud.to_string();
        for b in BAUDS {
            combo_add(baud, b);
        }
        if !BAUDS.contains(&current_baud.as_str()) {
            combo_add(baud, &current_baud);
        }
        let i = SendMessageW(baud, CB_FINDSTRINGEXACT, usize::MAX, wide(&current_baud).as_ptr() as LPARAM);
        SendMessageW(baud, CB_SETCURSEL, i.max(0) as WPARAM, 0);

        label("TCP port", 24, 271, 74);
        let tcp = add(
            "EDIT",
            &cfg.tcp_port().map(|p| p.to_string()).unwrap_or_default(),
            (ES_NUMBER | ES_AUTOHSCROLL) as u32 | WS_TABSTOP,
            WS_EX_CLIENTEDGE,
            (100, 268, 60, 23),
            0,
            font,
        );
        SendMessageW(tcp, EM_SETLIMITTEXT, 5, 0);
        add("BUTTON", "Apply", BS_PUSHBUTTON as u32 | WS_TABSTOP, 0, (332, 266, 90, 27), ID_APPLY, font);

        let check = |text: &str, x: i32, w: i32, id: i32, on: bool| {
            let c = add("BUTTON", text, BS_AUTOCHECKBOX as u32 | WS_TABSTOP, 0, (x, 300, w, 20), id, font);
            set_checked(c, on);
            c
        };
        let in_tray = check("Start in tray", 24, 150, ID_IN_TRAY, cfg.start_in_tray);
        let log_file = check("Error logging to file", 222, 200, ID_LOG_FILE, cfg.log_to_file);

        group("Activity", 338, 170);
        let activity = add(
            "EDIT",
            "",
            (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32 | WS_VSCROLL | WS_TABSTOP,
            WS_EX_CLIENTEDGE,
            (20, 358, 400, 140),
            0,
            font,
        );
        SendMessageW(activity, EM_SETLIMITTEXT, 0, 0);

        add("BUTTON", "Open log", BS_PUSHBUTTON as u32 | WS_TABSTOP, 0, (10, 518, 100, 28), ID_OPEN_LOG, font);
        add("BUTTON", "Hide to tray", BS_PUSHBUTTON as u32 | WS_TABSTOP, 0, (226, 518, 100, 28), ID_HIDE, font);
        add("BUTTON", "Quit", BS_PUSHBUTTON as u32 | WS_TABSTOP, 0, (332, 518, 98, 28), ID_QUIT, font);

        let ui: &'static Ui = Box::leak(Box::new(Ui {
            hwnd,
            shared,
            banner,
            values,
            port,
            baud,
            tcp,
            in_tray,
            log_file,
            activity,
            brushes: [CreateSolidBrush(GREEN), CreateSolidBrush(YELLOW), CreateSolidBrush(RED)],
            level: Cell::new(Level::Waiting),
            server_error: Cell::new(false),
            log_seq: Cell::new(u64::MAX),
            has_tray: Cell::new(false),
        }));
        UI.with(|u| u.set(Some(ui)));
        refresh(ui);
        // Refreshed twice a second (the message loop in tray.rs calls refresh)
        SetTimer(hwnd, 1, 500, None);
        Some(ui)
    }
}

/// Whether there is a tray icon to hide the window to.
pub fn set_has_tray(ui: &Ui, yes: bool) {
    ui.has_tray.set(yes);
}

pub fn show(ui: &Ui) {
    refresh(ui);
    unsafe {
        if IsIconic(ui.hwnd) != 0 {
            ShowWindow(ui.hwnd, SW_RESTORE);
        } else {
            ShowWindow(ui.hwnd, SW_SHOW);
        }
        SetForegroundWindow(ui.hwnd);
    }
}

fn hide(ui: &Ui) {
    unsafe {
        if ui.has_tray.get() {
            ShowWindow(ui.hwnd, SW_HIDE);
        } else {
            // No tray icon to come back from: minimize to the taskbar instead
            ShowWindow(ui.hwnd, SW_MINIMIZE);
        }
    }
}

/// End the message loop: tray.rs then removes the icon and exits.
pub fn quit() {
    unsafe { PostQuitMessage(0) };
}

pub fn open_log(ui: &Ui) {
    let path = crate::log_path();
    if path.exists() {
        tray::notepad(path);
    } else {
        tray::info_box(
            ui.hwnd,
            &format!(
                "There is no log file yet.\n\nTick \"Error logging to file\" to write one:\n{}",
                path.display()
            ),
        );
    }
}

/// The banner: how the KAT500 link is doing.
fn status(port: &str, st: &TunerState) -> (Level, String) {
    if st.link_up {
        (Level::Connected, format!("KAT500 connected on {}", port))
    } else if let Some(e) = &st.port_error {
        (Level::NotConnected, format!("KAT500 not connected: {}", e))
    } else {
        (Level::Waiting, format!("Waiting for KAT500 on {}", port))
    }
}

fn clients(n: usize) -> String {
    match n {
        1 => "1 client".to_string(),
        n => format!("{} clients", n),
    }
}

/// Tray tooltip text (Windows shows up to 127 characters).
pub fn tooltip(ui: &Ui) -> String {
    let cfg = ui.shared.live.get();
    let st = ui.shared.state.lock().unwrap().clone();
    let (_, mut kat) = status(&cfg.serial_port, &st);
    if let (true, Some(v)) = (st.link_up, st.vswr) {
        kat.push_str(&format!(", SWR {:.2}", v));
    }
    let text = format!("KAT500 Server\n{}\n{}", kat, clients(ui.shared.hub.count()));
    text.chars().take(127).collect()
}

/// Bring the window up to date with the server.
pub fn refresh(ui: &Ui) {
    let cfg = ui.shared.live.get();
    let st = ui.shared.state.lock().unwrap().clone();

    let (level, text) = status(&cfg.serial_port, &st);
    if level != ui.level.get() {
        ui.level.set(level);
        unsafe { InvalidateRect(ui.banner, null(), 1) };
    }
    set_text(ui.banner, &text);

    let dash = |v: Option<String>| v.unwrap_or_else(|| "-".to_string());
    let v = &ui.values;
    set_text(v[FIRMWARE], &dash(st.version.clone()));
    set_text(v[SERIAL_NO], &dash(st.serial.clone()));
    set_text(v[BAND], &dash(st.band.and_then(|b| kat::BANDS.get(b as usize)).map(|b| b.to_string())));
    set_text(v[FREQ], &dash(st.freq_khz.map(|f| format!("{} kHz", f))));
    set_text(v[ANTENNA], &dash(st.antenna.map(|a| a.to_string())));
    set_text(v[MODE], &dash(st.mode.map(|m| m.name().to_string())));
    set_text(
        v[SWR],
        &dash(st.vswr.map(|s| {
            if st.tuning {
                format!("{:.2}  tuning", s)
            } else {
                format!("{:.2}", s)
            }
        })),
    );
    set_text(v[FAULT], &dash(st.fault.map(|f| kat::fault_text(f).to_string())));

    let port = cfg.tcp_port().map(|p| p.to_string()).unwrap_or_else(|| cfg.listen.clone());
    let listen_error = ui.shared.live.listen_error.lock().unwrap().clone();
    let server = match &listen_error {
        Some(e) => format!("TCP port {}: {}", port, e),
        None => format!("TCP port {}, {}", port, clients(ui.shared.hub.count())),
    };
    if listen_error.is_some() != ui.server_error.get() {
        ui.server_error.set(listen_error.is_some());
        unsafe { InvalidateRect(v[SERVER], null(), 1) };
    }
    set_text(v[SERVER], &server);

    let seq = crate::log_seq();
    if seq != ui.log_seq.get() {
        ui.log_seq.set(seq);
        set_text(ui.activity, &crate::recent_log().join("\r\n"));
        unsafe { SendMessageW(ui.activity, WM_VSCROLL, SB_BOTTOM as WPARAM, 0) };
    }
}

/// Use the settings in the window: COM port, speed and TCP port.
fn apply(ui: &Ui) {
    let live = &ui.shared.live;
    let port = get_text(ui.port).trim().to_string();
    if port.is_empty() {
        tray::warning_box(ui.hwnd, "Choose the COM port the KAT500 is on.");
        return;
    }
    let Ok(baud) = get_text(ui.baud).trim().parse::<u32>() else {
        tray::warning_box(ui.hwnd, "Choose the KAT500's serial speed.");
        return;
    };
    let tcp = match get_text(ui.tcp).trim().parse::<u16>() {
        Ok(p) if p > 0 => p,
        _ => {
            tray::warning_box(ui.hwnd, "The TCP port must be a number from 1 to 65535.");
            return;
        }
    };

    let cfg = live.get();
    let listen = cfg.listen_on_port(tcp);
    let not_listening = live.listen_error.lock().unwrap().is_some();
    if listen != cfg.listen || not_listening {
        match net::listen(&listen) {
            Ok(l) => {
                let _ = ui.shared.new_listener.send(l);
                *live.listen_error.lock().unwrap() = None;
            }
            Err(e) => {
                tray::warning_box(
                    ui.hwnd,
                    &format!("Cannot use TCP port {}: {}\n\nThe settings were not changed.", tcp, e),
                );
                return;
            }
        }
    }

    let saved = live.update(|c| {
        c.serial_port = port.clone();
        c.baud = baud;
        c.listen = listen.clone();
    });
    log(&format!(
        "Settings: KAT500 on {} at {} bit/s, TCP port {}",
        port, baud, tcp
    ));
    if let Err(e) = saved {
        tray::warning_box(ui.hwnd, &format!("The settings are in use but were not saved: {}", e));
    }
    refresh(ui);
}

fn save_checkbox(ui: &Ui, f: impl FnOnce(&mut crate::config::Config)) {
    if let Err(e) = ui.shared.live.update(f) {
        tray::warning_box(ui.hwnd, &format!("The setting was not saved: {}", e));
    }
}

fn command(ui: &Ui, id: i32, code: u32) {
    match (id, code) {
        // Refresh the port list each time it is opened (USB adapters come and go)
        (ID_PORT, CBN_DROPDOWN) => {
            let current = get_text(ui.port);
            fill_ports(ui.port, &current);
        }
        (ID_APPLY, BN_CLICKED) => apply(ui),
        (ID_IN_TRAY, BN_CLICKED) => {
            let on = checked(ui.in_tray);
            save_checkbox(ui, |c| c.start_in_tray = on);
        }
        (ID_LOG_FILE, BN_CLICKED) => {
            let on = checked(ui.log_file);
            if let Err(e) = crate::set_log_file(on) {
                set_checked(ui.log_file, false);
                tray::warning_box(ui.hwnd, &e);
                return;
            }
            save_checkbox(ui, |c| c.log_to_file = on);
            if on {
                log(&format!("Logging to {}", crate::log_path().display()));
            } else {
                log("Logging to file off");
            }
        }
        (ID_OPEN_LOG, BN_CLICKED) => open_log(ui),
        (ID_HIDE, BN_CLICKED) => hide(ui),
        (ID_QUIT, BN_CLICKED) => {
            let text = wide("Stop KAT500 Server?\n\nClients lose the KAT500 until it is started again.");
            let title = wide("KAT500 Server");
            let answer = unsafe {
                MessageBoxW(ui.hwnd, text.as_ptr(), title.as_ptr(), MB_YESNO | MB_ICONQUESTION)
            };
            if answer == IDYES {
                quit();
            }
        }
        _ => {}
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(ui) = UI.with(|u| u.get()) else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        WM_COMMAND => {
            command(ui, (wparam & 0xffff) as i32, ((wparam >> 16) & 0xffff) as u32);
            0
        }
        // Close and minimize hide the window: the server keeps running in the tray
        WM_CLOSE => {
            hide(ui);
            0
        }
        WM_SYSCOMMAND if (wparam as u32 & 0xfff0) == SC_MINIMIZE && ui.has_tray.get() => {
            hide(ui);
            0
        }
        WM_CTLCOLORSTATIC => {
            let (dc, ctl) = (wparam as HDC, lparam as HWND);
            if ctl == ui.banner {
                let (bg, fg, brush) = match ui.level.get() {
                    Level::Connected => (GREEN, WHITE, ui.brushes[0]),
                    Level::Waiting => (YELLOW, BLACK, ui.brushes[1]),
                    Level::NotConnected => (RED, WHITE, ui.brushes[2]),
                };
                SetBkColor(dc, bg);
                SetTextColor(dc, fg);
                brush as LRESULT
            } else if ctl == ui.activity {
                // The read-only log reads better on the usual white
                SetBkColor(dc, GetSysColor(COLOR_WINDOW));
                SetTextColor(dc, GetSysColor(COLOR_WINDOWTEXT));
                GetSysColorBrush(COLOR_WINDOW) as LRESULT
            } else if ctl == ui.values[SERVER] && ui.server_error.get() {
                SetBkColor(dc, GetSysColor(COLOR_BTNFACE));
                SetTextColor(dc, RED);
                GetSysColorBrush(COLOR_BTNFACE) as LRESULT
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---- Control helpers ----

fn get_text(h: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(h);
        let mut buf = vec![0u16; n as usize + 1];
        let got = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..got.max(0) as usize])
    }
}

/// Set a control's text if it is different (no flicker when nothing changed).
fn set_text(h: HWND, text: &str) {
    if get_text(h) != text {
        unsafe { SetWindowTextW(h, wide(text).as_ptr()) };
    }
}

fn checked(h: HWND) -> bool {
    unsafe { SendMessageW(h, BM_GETCHECK, 0, 0) == BST_CHECKED as LRESULT }
}

fn set_checked(h: HWND, on: bool) {
    let v = if on { BST_CHECKED } else { BST_UNCHECKED };
    unsafe { SendMessageW(h, BM_SETCHECK, v as WPARAM, 0) };
}

fn combo_add(h: HWND, text: &str) {
    unsafe { SendMessageW(h, CB_ADDSTRING, 0, wide(text).as_ptr() as LPARAM) };
}

/// List the serial ports (COM3 before COM10), keeping what is typed in the box.
fn fill_ports(h: HWND, current: &str) {
    let mut names: Vec<String> = serialport::available_ports()
        .map(|v| v.into_iter().map(|p| p.port_name).collect())
        .unwrap_or_default();
    names.sort_by(|a, b| (a.len(), a).cmp(&(b.len(), b)));
    names.dedup();
    unsafe { SendMessageW(h, CB_RESETCONTENT, 0, 0) };
    for n in &names {
        combo_add(h, n);
    }
    unsafe { SetWindowTextW(h, wide(current).as_ptr()) };
}
