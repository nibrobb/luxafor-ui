use std::{collections::HashMap, error::Error, str::FromStr};

use luxafor::{Device, SolidColor, usb_hid::USBDeviceDiscovery};
use tauri::{
    App, AppHandle, Manager, Window, WindowEvent,
    menu::{AboutMetadataBuilder, MenuBuilder, MenuEvent},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
};

use logging::{debug, error, info};

mod logging;
#[cfg(feature = "slack_sync")]
mod slack_api;

const PKG_NAME: &str = "Luxafor-ui";
const AUTHOR: &str = "Robin Kristiansen";
const COMMENTS: &str = "A simple app to control your Luxafor Flag";
const COPYRIGHT: &str = include_str!("copyright.txt");
const SETTINGS_FILENAME: &str = "settings.json";

const MAIN_WINDOW: &str = "main";
const MENU_SHOW: &str = "luxafor_ui";
const MENU_QUIT: &str = "quit";

// TODO: Implement this
// fn profile_to_color(profile: &SlackUserProfile) -> SolidColor { ... }

#[cfg_attr(feature = "tracing", tracing::instrument(skip(app), err))]
#[tauri::command]
async fn set_light_color(app: AppHandle, color: &str) -> Result<(), String> {
    // `None` means "off".
    let color = match color.to_lowercase().as_str() {
        "off" => None,
        other => Some(SolidColor::from_str(other).map_err(|_| String::from("Invalid color"))?),
    };

    let discovery = USBDeviceDiscovery::new().map_err(|e| e.to_string())?;
    let device = discovery.device().map_err(|e| e.to_string())?;
    debug!("Found device: {}", device.id());

    let written = match &color {
        None => device.turn_off(),
        Some(color) => device.set_solid_color(color.clone()),
    };
    ignore_padded_write(written).map_err(|e| e.to_string())?;

    slack::sync_color(&app, color.as_ref())
        .await
        .map_err(|e| format!("Light was set, but Slack sync failed: {e}"))
}

/// Works around a bug in the [`luxafor` crate](https://crates.io/crates/luxafor)
/// (v0.3.0), which reports successful writes as failed on Windows.
///
/// Windows pads every HID write to the device's full report length, so more bytes
/// are written than the `luxafor` crate passed in. The `luxafor` crate returns that
/// mismatch as [`luxafor::error::Error::InvalidRequest`] even though the light
/// changed. It returns the same error for a write that really failed, so on Windows
/// the two can't be told apart; a missing device is still caught earlier, when it
/// is opened.
fn ignore_padded_write(
    result: Result<(), luxafor::error::Error>,
) -> Result<(), luxafor::error::Error> {
    match result {
        Err(luxafor::error::Error::InvalidRequest) if cfg!(windows) => Ok(()),
        other => other,
    }
}

/// # Errors
/// Returns an error if the Tauri application fails to start or run.
pub fn run() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let builder = tauri::Builder::default()
        // Tauri requires the single-instance plugin to be registered first.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            info!(
                "a new app instance was opened with {args:?} and the deep link event was already triggered"
            );
            show_main_window(app);
        }))
        .plugin(tauri_plugin_store::Builder::default().build());

    slack::register_plugins(builder)
        .setup(setup)
        .on_window_event(on_window_event)
        .invoke_handler(tauri::generate_handler![set_light_color])
        .run(tauri::generate_context!())?;

    Ok(())
}

fn setup(app: &mut App) -> Result<(), Box<dyn Error>> {
    info!("Starting Luxafor-ui");
    init_settings_store(app)?;
    slack::setup(app)?;
    build_tray(app)?;
    Ok(())
}

/// Creates the settings store in the app config directory, seeded with defaults.
fn init_settings_store(app: &App) -> Result<(), Box<dyn Error>> {
    let app_config_dir = app.path().app_config_dir()?;
    std::fs::create_dir_all(&app_config_dir)?;

    let settings_path = app_config_dir.join(SETTINGS_FILENAME);
    info!("Settings path: {}", settings_path.display());

    let store = tauri_plugin_store::StoreBuilder::new(app, settings_path)
        .defaults(slack::store_defaults()?)
        .build()?;
    debug!("Store contents:\n{:#?}", store.entries());
    Ok(())
}

fn build_tray(app: &App) -> Result<TrayIcon, Box<dyn Error>> {
    let icon = app
        .default_window_icon()
        .cloned()
        .ok_or("App has no default window icon")?;

    let about_meta = AboutMetadataBuilder::new()
        .name(Some(PKG_NAME))
        .authors(Some(vec![AUTHOR.into()]))
        .comments(Some(COMMENTS))
        .copyright(Some(COPYRIGHT))
        .icon(Some(icon.clone()))
        .build();

    let menu = MenuBuilder::new(app)
        .text(MENU_SHOW, PKG_NAME)
        .about_with_text("About", Some(about_meta));
    let menu = slack::extend_menu(menu)
        .separator()
        .text(MENU_QUIT, "Quit")
        .build()?;

    let tray = TrayIconBuilder::new()
        .menu(&menu)
        .tooltip(PKG_NAME)
        .show_menu_on_left_click(true)
        .icon(icon)
        .on_menu_event(|app, event| on_menu_event(app, &event))
        .on_tray_icon_event(|tray, event| on_tray_icon_event(tray, &event))
        .build(app)?;
    Ok(tray)
}

fn on_menu_event(app: &AppHandle, event: &MenuEvent) {
    match event.id.as_ref() {
        MENU_SHOW => show_main_window(app),
        MENU_QUIT => app.exit(0),
        other => slack::on_menu_event(other),
    }
}

fn on_tray_icon_event(tray: &TrayIcon, event: &TrayIconEvent) {
    if matches!(
        event,
        TrayIconEvent::DoubleClick {
            button: MouseButton::Left,
            ..
        } | TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        }
    ) {
        show_main_window(tray.app_handle());
    }
}

/// Hides the main window instead of closing it, so the app keeps running in the tray.
fn on_window_event(window: &Window, event: &WindowEvent) {
    if window.label() != MAIN_WINDOW {
        return;
    }
    if let WindowEvent::CloseRequested { api, .. } = event {
        api.prevent_close();
        if let Err(e) = window.hide() {
            error!("Could not hide main window: {e}");
        }
    }
}

fn show_main_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
        error!("Main window not found");
        return;
    };
    let result = window
        .show()
        .and_then(|()| window.unminimize())
        .and_then(|()| window.set_focus());
    if let Err(e) = result {
        error!("Could not show main window: {e}");
    }
}

/// Slack integration: the only place in this file that depends on `slack_sync`.
///
/// The disabled build gets a stand-in module with the same functions as no-ops,
/// so callers above never need a `#[cfg]`.
#[cfg(feature = "slack_sync")]
mod slack {
    use super::{App, AppHandle, Error, HashMap, Manager, MenuBuilder, SolidColor};
    use crate::logging::{debug, error, info};
    use crate::slack_api::{self, SlackApiTokens, SlackSettings};
    use std::sync::atomic::{AtomicBool, Ordering};
    use tauri::{Builder, Wry};
    use tauri_plugin_deep_link::{DeepLinkExt, OpenUrlEvent};

    const MENU_ADD_TO_SLACK: &str = "add_to_slack";

    static WARNED_MISSING_TOKENS: AtomicBool = AtomicBool::new(false);

    /// Warns about missing Slack tokens at most once per app session.
    fn warn_missing_tokens_once(app: &AppHandle) {
        if !WARNED_MISSING_TOKENS.swap(true, Ordering::Relaxed) {
            SlackSettings::warn_missing_tokens(app);
        }
    }

    pub(super) fn register_plugins(builder: Builder<Wry>) -> Builder<Wry> {
        builder
            .plugin(tauri_plugin_deep_link::init())
            .plugin(tauri_plugin_opener::init())
    }

    pub(super) fn store_defaults() -> serde_json::Result<HashMap<String, serde_json::Value>> {
        Ok(HashMap::from([
            (
                SlackSettings::TOKENS_KEY.to_string(),
                serde_json::to_value(SlackApiTokens::default())?,
            ),
            (
                SlackSettings::STATUS_MAP_KEY.to_string(),
                serde_json::to_value(SlackSettings::default_status_map())?,
            ),
        ]))
    }

    /// Registers the deep-link handler that receives OAuth tokens, and warns
    /// if no tokens are stored yet. Must run after the settings store exists.
    pub(super) fn setup(app: &App) -> Result<(), Box<dyn Error>> {
        debug!("SLACK_OAUTH_URL: {}", slack_api::SLACK_OAUTH_URL);

        #[cfg(any(target_os = "linux", all(debug_assertions, windows)))]
        app.deep_link().register_all()?;

        #[cfg(feature = "tracing")]
        if let Some(urls) = app.deep_link().get_current()? {
            // app was likely started by a deep link
            debug!("deep_link().get_current() URLs: {:?}", urls);
        }

        let app_handle = app.handle().clone();
        app.deep_link().on_open_url(move |event: OpenUrlEvent| {
            let urls = event.urls();
            debug!("deep_link().on_open_url() URLs: {:?}", &urls);
            let app_handle = app_handle.clone();
            tauri::async_runtime::spawn(async move {
                handle_auth_deep_link(&app_handle, urls[0].clone()).await;
            });
        });

        let settings = SlackSettings::load(app.handle()).unwrap_or_default();
        if !settings.slack_tokens.has_any() {
            warn_missing_tokens_once(app.handle());
        }
        Ok(())
    }

    async fn handle_auth_deep_link(app: &AppHandle, url: tauri::Url) {
        let tokens = match slack_api::try_parse_deep_link(url).await {
            Ok(tokens) => tokens,
            Err(e) => {
                error!("{e}");
                return;
            }
        };
        info!(
            "\nTokens were acquired successfully\nUser\t{:?}\nBot:\t{:?}\n",
            tokens.user_token(),
            tokens.bot_token()
        );
        if let Err(e) = slack_api::store_tokens(app, tokens) {
            error!("Could not store tokens: {e}");
        }
    }

    pub(super) fn extend_menu<M: Manager<Wry>>(
        menu: MenuBuilder<'_, Wry, M>,
    ) -> MenuBuilder<'_, Wry, M> {
        menu.separator().text(MENU_ADD_TO_SLACK, "Add to Slack")
    }

    pub(super) fn on_menu_event(id: &str) {
        if id == MENU_ADD_TO_SLACK {
            debug!("Add to Slack pressed");
            if let Err(e) = tauri_plugin_opener::open_url(slack_api::SLACK_OAUTH_URL, None::<&str>)
            {
                error!("Could not open {}: {e}", slack_api::SLACK_OAUTH_URL);
            }
        }
    }

    /// Mirrors the light color to the user's Slack status. `None` (light off)
    /// clears the status; a color with no mapping leaves it unchanged.
    pub(super) async fn sync_color(
        app: &AppHandle,
        color: Option<&SolidColor>,
    ) -> Result<(), String> {
        let settings = SlackSettings::load(app).unwrap_or_default();
        if !settings.slack_tokens.has_any() {
            warn_missing_tokens_once(app);
            return Ok(());
        }

        let profile = match color {
            None => SlackSettings::cleared_profile(),
            Some(_) if settings.slack_status_map.is_empty() => {
                SlackSettings::warn_missing_status_map(app);
                return Err("Slack status map is empty".into());
            }
            Some(color) => {
                let Some(profile) = settings.profile_for_color(color) else {
                    debug!("No Slack status mapped for {color}; leaving status unchanged");
                    return Ok(());
                };
                profile
            }
        };
        slack_api::slack_set_profile(profile, settings.slack_tokens).await
    }
}

/// No-op stand-in for the Slack integration when `slack_sync` is disabled.
#[cfg(not(feature = "slack_sync"))]
#[allow(clippy::unnecessary_wraps, clippy::unused_async)]
mod slack {
    use super::{App, AppHandle, Error, HashMap, Manager, MenuBuilder, SolidColor};
    use tauri::{Builder, Wry};

    pub(super) fn register_plugins(builder: Builder<Wry>) -> Builder<Wry> {
        builder
    }

    pub(super) fn store_defaults() -> serde_json::Result<HashMap<String, serde_json::Value>> {
        Ok(HashMap::new())
    }

    pub(super) fn setup(_app: &App) -> Result<(), Box<dyn Error>> {
        Ok(())
    }

    pub(super) fn extend_menu<M: Manager<Wry>>(
        menu: MenuBuilder<'_, Wry, M>,
    ) -> MenuBuilder<'_, Wry, M> {
        menu
    }

    pub(super) fn on_menu_event(_id: &str) {}

    pub(super) async fn sync_color(
        _app: &AppHandle,
        _color: Option<&SolidColor>,
    ) -> Result<(), String> {
        Ok(())
    }
}
