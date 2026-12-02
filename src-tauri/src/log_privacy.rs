use tauri::{plugin::TauriPlugin, Runtime};
use tauri_plugin_log::{Target, TargetKind};

fn home_spellings(home: &str) -> Vec<String> {
    // Include the native spelling, slash-normalized paths, and paths written with Debug.
    let mut spellings = vec![
        home.replace('\\', "\\\\"),
        home.to_owned(),
        home.replace('\\', "/"),
    ];
    spellings.dedup();
    spellings
}

fn redact_home(message: &str, spellings: &[String]) -> String {
    spellings.iter().fold(message.to_owned(), |text, home| {
        text.replace(home, "[home]")
    })
}

fn redact_target(kind: TargetKind, spellings: Vec<String>) -> Target {
    Target::new(kind).format(move |out, message, _| {
        let redacted = redact_home(&message.to_string(), &spellings);
        out.finish(format_args!("{redacted}"));
    })
}

fn current_home_spellings() -> Vec<String> {
    dirs::home_dir()
        .filter(|path| path.is_absolute() && path.parent().is_some())
        .map_or_else(Vec::new, |path| home_spellings(&path.to_string_lossy()))
}

pub(crate) fn redact_home_directory(message: &str) -> String {
    redact_home(message, &current_home_spellings())
}

pub(crate) fn plugin<R: Runtime>() -> TauriPlugin<R> {
    let spellings = current_home_spellings();
    tauri_plugin_log::Builder::default()
        .targets([
            redact_target(TargetKind::Stdout, spellings.clone()),
            redact_target(TargetKind::LogDir { file_name: None }, spellings),
        ])
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_log_messages_omit_the_home_directory() {
        let spellings = home_spellings("/home/Account Name");
        assert_eq!(
            redact_home(
                "Failed to open /home/Account Name/Music/song.flac",
                &spellings
            ),
            "Failed to open [home]/Music/song.flac"
        );
    }

    #[test]
    fn windows_home_is_redacted_in_native_normalized_and_debug_paths() {
        let spellings = home_spellings(r"C:\Users\Account Name");
        for path in [
            r"C:\Users\Account Name\Music",
            "C:/Users/Account Name/Music",
            r"C:\\Users\\Account Name\\Music",
        ] {
            let redacted = redact_home(path, &spellings);
            assert!(redacted.starts_with("[home]"));
            assert!(redacted.ends_with("Music"));
        }
    }
}
