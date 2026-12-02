use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager, Runtime, Webview};

use crate::desktop_integration::{
    DesktopControlAction, EVENT_DESKTOP_CONTROL_ACTION, MAIN_WINDOW_LABEL, MINI_WINDOW_LABEL,
};

const EVENT_DESKTOP_SEEK: &str = "desktop-seek";
const EVENT_DESKTOP_SNAPSHOT_REQUEST: &str = "desktop-snapshot-request";

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum MiniPlayerControl {
    TogglePlay,
    Next,
    Previous,
    ShowMain,
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum MiniPlayerIntent {
    Control { action: MiniPlayerControl },
    Seek { position_secs: f64 },
    RequestSnapshot,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DesktopSeekPayload {
    position_secs: f64,
}

#[tauri::command]
fn send_intent<R: Runtime>(webview: Webview<R>, intent: MiniPlayerIntent) -> Result<(), String> {
    if webview.label() != MINI_WINDOW_LABEL || webview.window().label() != MINI_WINDOW_LABEL {
        return Err("Only the mini player can send mini-player intents".into());
    }

    let app = webview.app_handle();
    match intent {
        MiniPlayerIntent::Control { action } => {
            let action = match action {
                MiniPlayerControl::TogglePlay => DesktopControlAction::TogglePlay,
                MiniPlayerControl::Next => DesktopControlAction::Next,
                MiniPlayerControl::Previous => DesktopControlAction::Previous,
                MiniPlayerControl::ShowMain => DesktopControlAction::ShowMain,
            };
            app.emit_to(MAIN_WINDOW_LABEL, EVENT_DESKTOP_CONTROL_ACTION, action)
        }
        MiniPlayerIntent::Seek { position_secs } => {
            if !position_secs.is_finite() || position_secs < 0.0 {
                return Err("Seek position must be finite and nonnegative".into());
            }
            app.emit_to(
                MAIN_WINDOW_LABEL,
                EVENT_DESKTOP_SEEK,
                DesktopSeekPayload { position_secs },
            )
        }
        MiniPlayerIntent::RequestSnapshot => {
            app.emit_to(MAIN_WINDOW_LABEL, EVENT_DESKTOP_SNAPSHOT_REQUEST, ())
        }
    }
    .map_err(|error| error.to_string())
}

pub(crate) fn init<R: Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::new("mini-player")
        .invoke_handler(tauri::generate_handler![#![plugin(mini_player)] send_intent])
        .build()
}
