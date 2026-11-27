//! The launcher off screen: the icon in the notification area, what the close button does and the window hiding while
//! SA DE runs.

use std::sync::Mutex;

use tauri::menu::{Menu, MenuBuilder, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, CloseRequestApi, Emitter, Manager, Window, Wry};

use crate::{Launcher, focus_main, lock};

const OPEN: &str = "open";
const QUIT: &str = "quit";
// Windows cuts a notification icon's tip at 128 UTF-16 units.
const MAX_TIP_CHARS: usize = 120;

/// The icon and the server its tip and menu name, so they change only when that does.
pub struct Tray {
    icon: TrayIcon,
    playing: Mutex<Option<String>>,
}

pub fn setup(app: &App) -> tauri::Result<()> {
    let mut builder = TrayIconBuilder::with_id("main")
        .tooltip("DarqlineMP")
        .menu(&menu(app.handle(), None)?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            OPEN => focus_main(app),
            // The game, if open, goes on: the client plays without the launcher.
            QUIT => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                focus_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    let icon = builder.build(app)?;
    app.manage(Tray {
        icon,
        playing: Mutex::new(None),
    });
    Ok(())
}

fn menu(app: &AppHandle, playing: Option<&str>) -> tauri::Result<Menu<Wry>> {
    let mut menu = MenuBuilder::new(app);
    if let Some(server) = playing {
        // `&` marks a menu's access key on Windows; doubled it is shown as is.
        let status = MenuItemBuilder::with_id("status", format!("Playing on {}", server.replace('&', "&&")))
            .enabled(false)
            .build(app)?;
        menu = menu.item(&status).separator();
    }
    menu.item(&MenuItemBuilder::with_id(OPEN, "Open DarqlineMP").build(app)?)
        .separator()
        .item(&MenuItemBuilder::with_id(QUIT, "Quit DarqlineMP").build(app)?)
        .build()
}

/// ✕ and Alt+F4: into the notification area or out, as the player chose. Until they chose, the page asks and closes the
/// window again with the answer saved.
pub fn close_requested(window: &Window, api: &CloseRequestApi) {
    match window.state::<Launcher>().settings().close_to_tray {
        Some(false) => {}
        Some(true) => {
            api.prevent_close();
            let _ = window.hide();
        }
        None => {
            api.prevent_close();
            let _ = window.emit("close_asked", ());
        }
    }
}

/// SA DE has started: the launcher waits in the notification area.
pub fn hide(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
}

/// The server the icon's tip and menu name; None off a server.
pub fn set_playing(app: &AppHandle, playing: Option<String>) {
    let Some(tray) = app.try_state::<Tray>() else {
        return;
    };
    let mut shown = lock(&tray.playing);
    if *shown == playing {
        return;
    }
    let tip: String = match &playing {
        Some(server) => format!("DarqlineMP · Playing on {server}")
            .chars()
            .take(MAX_TIP_CHARS)
            .collect(),
        None => "DarqlineMP".into(),
    };
    let _ = tray.icon.set_tooltip(Some(tip));
    if let Ok(menu) = menu(app, playing.as_deref()) {
        let _ = tray.icon.set_menu(Some(menu));
    }
    *shown = playing;
}

/// The window back from the notification area; `focus` takes the foreground (not over a running game).
pub fn show(app: &AppHandle, focus: bool) {
    if focus {
        return focus_main(app);
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
    }
}
