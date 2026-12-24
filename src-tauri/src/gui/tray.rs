/// System Tray setup
use tauri::{
    App, Emitter, Manager,
    menu::{MenuBuilder, MenuItem, MenuItemBuilder},
    tray::{TrayIcon, TrayIconBuilder},
};

pub const MENU_SHOW: &str = "show";
pub const MENU_RESTART_ADMIN: &str = "restart_admin";
pub const MENU_PROFILE_PREV: &str = "profile_prev";
pub const MENU_PROFILE_NEXT: &str = "profile_next";
pub const MENU_QUIT: &str = "quit";

#[derive(Debug, PartialEq)]
struct TrayLabels {
    show: &'static str,
    admin: &'static str,
    previous: &'static str,
    next: &'static str,
    quit: &'static str,
    tooltip: &'static str,
}

fn tray_labels(language: &str, elevated: bool) -> TrayLabels {
    if language == "en" {
        TrayLabels {
            show: "Show KeyMaster Pro",
            admin: if elevated { "🛡️ Running as administrator" } else { "🛡️ Restart as administrator" },
            previous: "← Previous profile",
            next: "Next profile →",
            quit: "Quit",
            tooltip: "KeyMaster Pro - active",
        }
    } else {
        TrayLabels {
            show: "Показать KeyMaster Pro",
            admin: if elevated { "🛡️ Запущено как Администратор" } else { "🛡️ Перезапустить от Администратора" },
            previous: "← Предыдущий профиль",
            next: "Следующий профиль →",
            quit: "Выйти",
            tooltip: "KeyMaster Pro - активен",
        }
    }
}

struct NativeTrayMenu {
    show: MenuItem<tauri::Wry>,
    admin: MenuItem<tauri::Wry>,
    previous: MenuItem<tauri::Wry>,
    next: MenuItem<tauri::Wry>,
    quit: MenuItem<tauri::Wry>,
    elevated: bool,
}

/// Update the existing items: IDs, shortcuts, enabled state and handlers stay intact.
pub fn update_language(app: &tauri::AppHandle, language: &str) -> tauri::Result<()> {
    if let Some(menu) = app.try_state::<NativeTrayMenu>() {
        let labels = tray_labels(language, menu.elevated);
        menu.show.set_text(labels.show)?;
        menu.admin.set_text(labels.admin)?;
        menu.previous.set_text(labels.previous)?;
        menu.next.set_text(labels.next)?;
        menu.quit.set_text(labels.quit)?;
        if let Some(tray) = app.try_state::<TrayIcon>() {
            tray.set_tooltip(Some(labels.tooltip))?;
        }
    }
    Ok(())
}

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn switch_profile(direction: isize) {
    tauri::async_runtime::spawn(async move {
        let Ok(value) = crate::daemon::ipc_client::call("profile.list", None).await else {
            return;
        };
        let Some(profiles) = value.get("profiles").and_then(|value| value.as_array()) else {
            return;
        };
        if profiles.is_empty() {
            return;
        }
        let active = value
            .get("active")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        let current = profiles
            .iter()
            .position(|profile| profile.get("id").and_then(|value| value.as_str()) == Some(active))
            .unwrap_or(0) as isize;
        let target = (current + direction).rem_euclid(profiles.len() as isize) as usize;
        let target_id = profiles[target]
            .get("id")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        if let Some(id) = target_id {
            let _ = crate::daemon::ipc_client::call(
                "profile.activate",
                Some(serde_json::json!({ "id": id })),
            )
            .await;
        }
    });
}

pub fn setup_tray(app: &App) -> Result<(), Box<dyn std::error::Error>> {
    let is_elevated = {
        #[cfg(target_os = "windows")]
        {
            use windows::Win32::Security::{
                GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
            };
            use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
            unsafe {
                let mut token = windows::Win32::Foundation::HANDLE::default();
                if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_ok() {
                    let mut elevation = TOKEN_ELEVATION::default();
                    let mut size = 0;
                    let elevated = GetTokenInformation(
                        token,
                        TokenElevation,
                        Some(&mut elevation as *mut _ as *mut _),
                        std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                        &mut size,
                    )
                    .is_ok()
                        && elevation.TokenIsElevated != 0;
                    let _ = windows::Win32::Foundation::CloseHandle(token);
                    elevated
                } else {
                    false
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    };

    let language = crate::shared::config::load_config()
        .unwrap_or_default()
        .language;
    let labels = tray_labels(&language, is_elevated);
    let native = NativeTrayMenu {
        show: MenuItemBuilder::with_id(MENU_SHOW, labels.show).build(app)?,
        admin: MenuItemBuilder::with_id(MENU_RESTART_ADMIN, labels.admin)
            .enabled(!is_elevated)
            .build(app)?,
        previous: MenuItemBuilder::with_id(MENU_PROFILE_PREV, labels.previous).build(app)?,
        next: MenuItemBuilder::with_id(MENU_PROFILE_NEXT, labels.next).build(app)?,
        quit: MenuItemBuilder::with_id(MENU_QUIT, labels.quit).build(app)?,
        elevated: is_elevated,
    };
    let menu = MenuBuilder::new(app)
        .item(&native.show)
        .item(&native.admin)
        .separator()
        .item(&native.previous)
        .item(&native.next)
        .separator()
        .item(&native.quit)
        .build()?;

    let icon = match app.default_window_icon() {
        Some(icon) => icon.clone(),
        None => {
            tracing::warn!("Default window icon not found");
            return Err("Default window icon not found".into());
        }
    };

    let tray = TrayIconBuilder::new()
        .icon(icon)
        .tooltip(labels.tooltip)
        .menu(&menu)
        .on_menu_event(move |app, event| match event.id().as_ref() {
            MENU_SHOW => show_main_window(app),
            MENU_RESTART_ADMIN => {
                show_main_window(app);
                let _ = app.emit("app-restart-admin-requested", ());
            }
            MENU_PROFILE_PREV => switch_profile(-1),
            MENU_PROFILE_NEXT => switch_profile(1),
            MENU_QUIT => {
                show_main_window(app);
                let _ = app.emit("app-exit-requested", ());
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let tauri::tray::TrayIconEvent::Click {
                button,
                button_state,
                ..
            } = event
            {
                if button == tauri::tray::MouseButton::Left
                    && button_state == tauri::tray::MouseButtonState::Up
                {
                    show_main_window(tray.app_handle());
                }
            }
        })
        .build(app)?;

    app.manage(native);
    app.manage(tray);
    Ok(())
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_labels_cover_both_languages_and_privilege_states() {
        let en = tray_labels("en", false);
        assert_eq!((en.show, en.admin, en.previous, en.next, en.quit, en.tooltip),
            ("Show KeyMaster Pro", "🛡️ Restart as administrator", "← Previous profile",
             "Next profile →", "Quit", "KeyMaster Pro - active"));
        let ru = tray_labels("ru", false);
        assert_eq!((ru.show, ru.admin, ru.previous, ru.next, ru.quit, ru.tooltip),
            ("Показать KeyMaster Pro", "🛡️ Перезапустить от Администратора", "← Предыдущий профиль",
             "Следующий профиль →", "Выйти", "KeyMaster Pro - активен"));
        assert_eq!(tray_labels("en", true).admin, "🛡️ Running as administrator");
        assert_eq!(tray_labels("ru", true).admin, "🛡️ Запущено как Администратор");
        assert_eq!(tray_labels("unknown", false), ru);
    }
}
