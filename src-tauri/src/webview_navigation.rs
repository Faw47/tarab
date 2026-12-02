use tauri::{plugin::TauriPlugin, Manager, Runtime, Url};

fn is_app_document(url: &Url, app_origin: &Url) -> bool {
    url.scheme() == app_origin.scheme()
        && url.host_str() == app_origin.host_str()
        && url.port_or_known_default() == app_origin.port_or_known_default()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.path(), "" | "/" | "/index.html" | "/mini-player.html")
}

pub(crate) fn init<R: Runtime>() -> TauriPlugin<R> {
    tauri::plugin::Builder::new("app-navigation")
        .on_navigation(|webview, url| {
            let config = webview.app_handle().config();
            if let Some(dev_url) = config.build.dev_url.as_ref().filter(|_| tauri::is_dev()) {
                return is_app_document(url, dev_url);
            }

            // Match Tauri's internal document origin. The Windows WebView maps the custom
            // protocol onto an HTTP(S) localhost hostname instead of the native scheme.
            let use_https = config
                .app
                .windows
                .iter()
                .find(|window| window.label == webview.label())
                .is_some_and(|window| window.use_https_scheme);
            let origin = if cfg!(target_os = "windows") {
                if use_https {
                    "https://tauri.localhost"
                } else {
                    "http://tauri.localhost"
                }
            } else {
                "tauri://localhost"
            };
            Url::parse(origin).is_ok_and(|origin| is_app_document(url, &origin))
        })
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_and_development_origins_allow_both_app_documents() {
        for origin in [
            "tauri://localhost",
            "http://tauri.localhost",
            "https://tauri.localhost",
            "http://localhost:1420",
        ] {
            let origin = Url::parse(origin).unwrap();
            for page in ["/", "/index.html", "/mini-player.html"] {
                assert!(is_app_document(&origin.join(page).unwrap(), &origin));
            }
        }
    }

    #[test]
    fn external_documents_and_other_local_services_are_disallowed() {
        let origin = Url::parse("http://localhost:1420").unwrap();
        for document in [
            "https://github.com/Faw47/tarab",
            "http://localhost:5173/",
            "http://localhost:1420/other.html",
            "file:///home/user/notes.html",
        ] {
            assert!(!is_app_document(&Url::parse(document).unwrap(), &origin));
        }
    }
}
