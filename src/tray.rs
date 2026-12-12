//! Windows: the notification-area (tray) icon, with the server's status in its tooltip
//! and a menu to open the log and settings or quit. Also the console and message-box
//! helpers, since the .exe has no console of its own.

use crate::{log, net::Hub, proto::TunerState};
use std::{
    path::Path,
    process::Command,
    ptr::null_mut,
    sync::{Arc, Mutex},
};
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    Icon, TrayIconBuilder,
};
use windows_sys::Win32::{
    System::Console::{AllocConsole, AttachConsole, ATTACH_PARENT_PROCESS},
    UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, MessageBoxW, SetTimer, TranslateMessage, MB_ICONERROR,
        MB_OK, MSG, WM_TIMER,
    },
};

/// Use the console of the terminal this was started from, if any, so --help and the
/// log can be read there. Returns false when started from Explorer or a shortcut.
pub fn attach_console() -> bool {
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) != 0 }
}

/// Open a console window of our own (for --console when not started from a terminal).
pub fn new_console() {
    unsafe {
        AllocConsole();
    }
}

pub fn error_box(text: &str) {
    let text = wide(text);
    let title = wide("KAT500 Server");
    unsafe {
        MessageBoxW(null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR);
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Show the tray icon and run its message loop on this thread, until Quit.
pub fn run(state: Arc<Mutex<TunerState>>, hub: Arc<Hub>, port: &str, config: &Path, log_file: &Path) {
    let open_log = MenuItem::new("Open log", true, None);
    let open_settings = MenuItem::new("Open settings", true, None);
    let quit = MenuItem::new("Quit", true, None);
    let menu = Menu::new();
    let _ = menu.append_items(&[
        &open_log,
        &open_settings,
        &PredefinedMenuItem::separator(),
        &quit,
    ]);

    let mut tip = status(&state, &hub, port);
    let mut builder = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip(&tip);
    // Resource 1 is the WR9R icon that build.rs puts in the .exe
    if let Ok(icon) = Icon::from_resource(1, None) {
        builder = builder.with_icon(icon);
    }
    let tray = match builder.build() {
        Ok(t) => t,
        Err(e) => {
            // No desktop (e.g. a task run before log-on): keep serving without the icon
            log(&format!("Cannot add the tray icon ({}) - running without it", e));
            loop {
                std::thread::park();
            }
        }
    };

    // A timer message every second, to keep the tooltip up to date
    unsafe {
        SetTimer(null_mut(), 0, 1000, None);
    }
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == open_log.id() {
                notepad(log_file);
            } else if ev.id == open_settings.id() {
                notepad(config);
            } else if ev.id == quit.id() {
                log("Quit from the tray menu");
                drop(tray);
                std::process::exit(0);
            }
        }
        if msg.message == WM_TIMER {
            let t = status(&state, &hub, port);
            if t != tip {
                let _ = tray.set_tooltip(Some(&t));
                tip = t;
            }
        }
    }
}

/// Tooltip text (Windows shows up to 127 characters).
fn status(state: &Mutex<TunerState>, hub: &Hub, port: &str) -> String {
    let kat = {
        let st = state.lock().unwrap();
        match (st.link_up, st.vswr) {
            (true, Some(v)) => format!("KAT500 on {}: SWR {:.2}", port, v),
            (true, None) => format!("KAT500 on {}", port),
            (false, _) => format!("KAT500 on {}: not answering", port),
        }
    };
    let clients = match hub.count() {
        1 => "1 client".to_string(),
        n => format!("{} clients", n),
    };
    format!("KAT500 Server\n{}\n{}", kat, clients)
}

fn notepad(file: &Path) {
    if let Err(e) = Command::new("notepad.exe").arg(file).spawn() {
        error_box(&format!("Cannot open {}: {}", file.display(), e));
    }
}
