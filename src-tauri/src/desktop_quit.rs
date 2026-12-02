use std::{thread, time::Duration};

use parking_lot::Mutex;
use tauri::{AppHandle, Emitter, ExitRequestApi, Manager};

use crate::audio::SharedAudioManager;
use crate::desktop_integration::{
    DesktopControlAction, EVENT_DESKTOP_CONTROL_ACTION, MAIN_WINDOW_LABEL,
};
use crate::fixed_store::{checkpoint_playback_position, SharedFixedStore};

const SESSION_SAVE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuitOrigin {
    Tauri(i32),
    #[cfg(target_os = "macos")]
    AppKit,
}

#[derive(Default)]
enum QuitPhase {
    #[default]
    Idle,
    Saving(QuitOrigin),
    Finished {
        acknowledged: bool,
    },
}

#[derive(Debug, PartialEq, Eq)]
enum QuitDecision {
    Save,
    Wait,
    Proceed,
}

enum QuitCompletion {
    Saved,
    SaveFailed,
    TimedOut,
}

impl QuitPhase {
    fn request(&mut self, origin: QuitOrigin) -> QuitDecision {
        match self {
            Self::Idle => {
                *self = Self::Saving(origin);
                QuitDecision::Save
            }
            Self::Saving(_pending) => {
                // A system logout arriving during a Tauri quit still needs its AppKit reply.
                #[cfg(target_os = "macos")]
                if origin == QuitOrigin::AppKit {
                    *_pending = origin;
                }
                QuitDecision::Wait
            }
            Self::Finished { .. } => QuitDecision::Proceed,
        }
    }

    fn finish(&mut self, acknowledged: bool) -> Option<QuitOrigin> {
        let Self::Saving(origin) = *self else {
            return None;
        };
        *self = Self::Finished { acknowledged };
        Some(origin)
    }

    fn needs_native_checkpoint(&self) -> bool {
        !matches!(self, Self::Finished { acknowledged: true })
    }
}

#[derive(Default)]
pub(crate) struct DesktopQuitState(Mutex<QuitPhase>);

pub(crate) fn on_exit_requested(app: &AppHandle, code: Option<i32>, api: &ExitRequestApi) {
    // Tauri does not allow preventing a request to restart.
    if code == Some(tauri::RESTART_EXIT_CODE) {
        return;
    }
    if postpone_until_session_is_saved(app, QuitOrigin::Tauri(code.unwrap_or(0))) {
        api.prevent_exit();
    }
}

pub(crate) fn checkpoint_unacknowledged_exit(app: &AppHandle) {
    // On Windows, Tao emits Exit directly from WM_ENDSESSION. The webview cannot finish a
    // save through IPC while the message handler is running.
    let Some(quit) = app.try_state::<DesktopQuitState>() else {
        return;
    };
    let needed = quit
        .0
        .try_lock()
        .is_some_and(|phase| phase.needs_native_checkpoint());
    if !needed {
        return;
    }
    let (Some(audio), Some(store)) = (
        app.try_state::<SharedAudioManager>(),
        app.try_state::<SharedFixedStore>(),
    ) else {
        return;
    };
    if let Some((track, position)) = audio.exit_position() {
        if let Err(error) = checkpoint_playback_position(&store, &track, position) {
            eprintln!("Could not checkpoint playback position at shutdown: {error}");
        }
    }
}

fn postpone_until_session_is_saved(app: &AppHandle, origin: QuitOrigin) -> bool {
    if app.get_webview_window(MAIN_WINDOW_LABEL).is_none() {
        return false;
    }

    match app.state::<DesktopQuitState>().0.lock().request(origin) {
        QuitDecision::Proceed => return false,
        QuitDecision::Wait => return true,
        QuitDecision::Save => {}
    }

    // An event can be delivered before the listener is registered, so even a successful emit
    // needs a timeout. Keep the renderer alive until it acknowledges the write or time expires.
    if let Err(error) = app.emit_to(
        MAIN_WINDOW_LABEL,
        EVENT_DESKTOP_CONTROL_ACTION,
        DesktopControlAction::Quit,
    ) {
        eprintln!("Could not request a final playback session save: {error}");
    }
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        thread::sleep(SESSION_SAVE_TIMEOUT);
        finish_quit(&app, QuitCompletion::TimedOut);
    });
    true
}

fn finish_quit(app: &AppHandle, completion: QuitCompletion) {
    let saved = matches!(completion, QuitCompletion::Saved);
    let Some(origin) = app.state::<DesktopQuitState>().0.lock().finish(saved) else {
        return;
    };
    if matches!(completion, QuitCompletion::TimedOut) {
        eprintln!("Timed out waiting for the final playback session save");
    }
    match origin {
        QuitOrigin::Tauri(code) => app.exit(code),
        #[cfg(target_os = "macos")]
        QuitOrigin::AppKit => macos::reply_to_termination_request(),
    }
}

/// The main renderer calls this after its fresh save and persistence queue have settled.
#[tauri::command]
pub(crate) fn desktop_quit_application(app: AppHandle, session_saved: bool) {
    let completion = if session_saved {
        QuitCompletion::Saved
    } else {
        QuitCompletion::SaveFailed
    };
    finish_quit(&app, completion);
}

#[cfg(target_os = "macos")]
pub(crate) use macos::install_termination_handler;

#[cfg(target_os = "macos")]
mod macos {
    use std::sync::OnceLock;

    use objc2::{
        ffi,
        runtime::{AnyObject, Imp, Sel},
        sel, MainThreadMarker,
    };
    use objc2_app_kit::{NSApplication, NSApplicationTerminateReply};

    use super::*;

    static APP: OnceLock<AppHandle> = OnceLock::new();
    type TerminationCallback =
        unsafe extern "C-unwind" fn(&AnyObject, Sel, &NSApplication) -> NSApplicationTerminateReply;

    pub(crate) fn install_termination_handler(app: &AppHandle) {
        if let Err(error) = install(app) {
            eprintln!("Could not install macOS system quit handling: {error}");
        }
    }

    fn install(app: &AppHandle) -> Result<(), &'static str> {
        let main = MainThreadMarker::new().ok_or("AppKit setup must run on the main thread")?;
        let application = NSApplication::sharedApplication(main);
        let delegate = application
            .delegate()
            .ok_or("the application delegate is unavailable")?;
        let class = AnyObject::class((*delegate).as_ref());
        let selector = sel!(applicationShouldTerminate:);
        if class.instance_method(selector).is_some() {
            return Err("the application delegate already handles termination");
        }

        // Tao's delegate implements applicationWillTerminate: only. Add AppKit's optional
        // earlier callback without replacing Tao's delegate or any existing implementation.
        // SAFETY: AppKit's declaration returns NSUInteger (Q on both supported Mac architectures),
        // with the Objective-C receiver, selector and NSApplication instance as parameters.
        let installed = unsafe {
            ffi::class_addMethod(
                std::ptr::from_ref(class).cast_mut(),
                selector,
                std::mem::transmute::<TerminationCallback, Imp>(should_terminate),
                c"Q@:@".as_ptr(),
            )
        };
        if !installed.as_bool() {
            return Err("Objective-C could not add the termination callback");
        }
        APP.set(app.clone())
            .map_err(|_| "the handler is already installed")?;
        // Reattach the same retained delegate so AppKit refreshes its optional callback checks.
        application.setDelegate(None);
        application.setDelegate(Some(&delegate));
        Ok(())
    }

    extern "C-unwind" fn should_terminate(
        _delegate: &AnyObject,
        _selector: Sel,
        _application: &NSApplication,
    ) -> NSApplicationTerminateReply {
        if APP
            .get()
            .is_some_and(|app| postpone_until_session_is_saved(app, QuitOrigin::AppKit))
        {
            NSApplicationTerminateReply::TerminateLater
        } else {
            NSApplicationTerminateReply::TerminateNow
        }
    }

    pub(super) fn reply_to_termination_request() {
        // AppKit may synchronously call Tao's applicationWillTerminate: when it receives the
        // reply. Queue it outside the active Tauri callback so Tao can reenter its event loop.
        dispatch2::DispatchQueue::main().exec_async(|| {
            if let Some(main) = MainThreadMarker::new() {
                NSApplication::sharedApplication(main).replyToApplicationShouldTerminate(true);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quit_waits_for_one_save_then_preserves_the_exit_code() {
        let mut phase = QuitPhase::default();

        assert_eq!(phase.finish(true), None);
        assert_eq!(phase.request(QuitOrigin::Tauri(7)), QuitDecision::Save);
        assert_eq!(phase.request(QuitOrigin::Tauri(0)), QuitDecision::Wait);
        assert_eq!(phase.finish(true), Some(QuitOrigin::Tauri(7)));
        assert!(!phase.needs_native_checkpoint());
        assert_eq!(phase.request(QuitOrigin::Tauri(7)), QuitDecision::Proceed);
        assert_eq!(phase.finish(true), None);
    }

    #[test]
    fn a_native_exit_without_an_acknowledgement_needs_a_checkpoint() {
        let mut phase = QuitPhase::default();
        assert!(phase.needs_native_checkpoint());
        assert_eq!(phase.request(QuitOrigin::Tauri(0)), QuitDecision::Save);
        assert!(phase.needs_native_checkpoint());
        assert_eq!(phase.finish(false), Some(QuitOrigin::Tauri(0)));
        assert!(phase.needs_native_checkpoint());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn system_quit_during_an_existing_save_gets_an_appkit_reply() {
        let mut phase = QuitPhase::default();

        assert_eq!(phase.request(QuitOrigin::Tauri(0)), QuitDecision::Save);
        assert_eq!(phase.request(QuitOrigin::AppKit), QuitDecision::Wait);
        assert_eq!(phase.finish(true), Some(QuitOrigin::AppKit));
    }
}
