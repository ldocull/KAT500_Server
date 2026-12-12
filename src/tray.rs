//! Windows: the notification-area (tray) icon, with the server's status in its tooltip
//! and a menu to show the window, open the log and settings, or quit. Runs the message
//! loop for the icon and the window. Also the console and message-box helpers, since
//! the .exe has no console of its own.

use crate::{
    log,
    window::{self, Shared},
};
use std::{path::Path, process::Command, ptr::null_mut};
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
};
use windows_sys::Win32::{
    Foundation::HWND,
    System::Console::{AllocConsole, AttachConsole, ATTACH_PARENT_PROCESS},
    UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, IsDialogMessageW, MessageBoxW, TranslateMessage,
        MB_ICONERROR, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MSG, WM_TIMER,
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
    message_box(null_mut(), text, MB_ICONERROR);
}

pub fn warning_box(owner: HWND, text: &str) {
    message_box(owner, text, MB_ICONWARNING);
}

pub fn info_box(owner: HWND, text: &str) {
    message_box(owner, text, MB_ICONINFORMATION);
}

fn message_box(owner: HWND, text: &str, icon: u32) {
    let text = wide(text);
    let title = wide("KAT500 Server");
    unsafe {
        MessageBoxW(owner, text.as_ptr(), title.as_ptr(), MB_OK | icon);
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Show the window (unless it starts in the tray) and the tray icon, and run their
/// message loop on this thread, until Quit.
pub fn run(shared: Shared) {
    let start_in_tray = shared.live.get().start_in_tray;
    let Some(ui) = window::create(shared) else {
        // No desktop (e.g. a task run before log-on): keep serving without a window
        log("Cannot open the window - running without it");
        loop {
            std::thread::park();
        }
    };

    let show = MenuItem::new("Show window", true, None);
    let open_log = MenuItem::new("Open log", true, None);
    let open_settings = MenuItem::new("Open settings file", true, None);
    let quit = MenuItem::new("Quit", true, None);
    let menu = Menu::new();
    let _ = menu.append_items(&[
        &show,
        &open_log,
        &open_settings,
        &PredefinedMenuItem::separator(),
        &quit,
    ]);

    let mut tip = window::tooltip(ui);
    let mut builder = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip(&tip);
    // Resource 1 is the WR9R icon that build.rs puts in the .exe
    if let Ok(icon) = Icon::from_resource(1, None) {
        builder = builder.with_icon(icon);
    }
    let tray = match builder.build() {
        Ok(t) => Some(t),
        Err(e) => {
            log(&format!("Cannot add the tray icon ({})", e));
            None
        }
    };
    window::set_has_tray(ui, tray.is_some());
    // Without a tray icon the window is the only way back in
    if !start_in_tray || tray.is_none() {
        window::show(ui);
    }

    let mut msg: MSG = unsafe { std::mem::zeroed() };
    while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
        unsafe {
            // Tab and the arrow keys move between the window's controls
            if IsDialogMessageW(ui.hwnd, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == show.id() {
                window::show(ui);
            } else if ev.id == open_log.id() {
                window::open_log(ui);
            } else if ev.id == open_settings.id() {
                notepad(&ui.shared.live.path);
            } else if ev.id == quit.id() {
                window::quit();
            }
        }
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            match ev {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
                | TrayIconEvent::DoubleClick { .. } => window::show(ui),
                _ => {}
            }
        }
        // The window's timer: refresh it and the tooltip
        if msg.message == WM_TIMER && msg.hwnd == ui.hwnd {
            window::refresh(ui);
            if let Some(tray) = &tray {
                let t = window::tooltip(ui);
                if t != tip {
                    let _ = tray.set_tooltip(Some(&t));
                    tip = t;
                }
            }
        }
    }
    log("Quit");
    drop(tray);
    std::process::exit(0);
}

pub fn notepad(file: &Path) {
    if let Err(e) = Command::new("notepad.exe").arg(file).spawn() {
        error_box(&format!("Cannot open {}: {}", file.display(), e));
    }
}
