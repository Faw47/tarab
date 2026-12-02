use crate::models::*;
use std::error::Error as StdError;
use std::io::Write;
use std::sync::{Arc, Mutex};
use tempfile::NamedTempFile;

#[cfg(target_os = "linux")]
use dbus::arg::RefArg;
#[cfg(target_os = "linux")]
use dbus::blocking::Connection;
#[cfg(target_os = "linux")]
use dbus::channel::Sender;
#[cfg(target_os = "linux")]
use dbus_crossroads::{Crossroads, IfaceBuilder};
#[cfg(target_os = "linux")]
use std::collections::HashMap;

pub struct LinuxMediaController {
    #[cfg(target_os = "linux")]
    connection: Option<Connection>,
    #[cfg(target_os = "linux")]
    crossroads: Option<Arc<Mutex<Crossroads>>>,
    event_handler: Option<Box<dyn Fn(MediaControlEvent) + Send>>,
    metadata: Option<MediaMetadata>,
    // MPRIS clients can open the URL for as long as this metadata is current.
    artwork_file: Option<NamedTempFile>,
    playback_info: Option<PlaybackInfo>,
    app_id: String,
    app_name: String,
}

impl LinuxMediaController {
    pub fn new() -> Self {
        LinuxMediaController {
            #[cfg(target_os = "linux")]
            connection: None,
            #[cfg(target_os = "linux")]
            crossroads: None,
            event_handler: None,
            metadata: None,
            artwork_file: None,
            playback_info: None,
            app_id: String::new(),
            app_name: String::new(),
        }
    }

    #[cfg(target_os = "linux")]
    fn setup_mpris(&mut self) -> Result<(), Box<dyn StdError>> {
        let conn = Connection::new_session()?;
        let name = format!("org.mpris.MediaPlayer2.{}", self.app_id);
        conn.request_name(&name, false, true, false)?;

        let mut cr = Crossroads::new();

        // MediaPlayer2 interface
        let iface_token = cr.register("org.mpris.MediaPlayer2", |b: &mut IfaceBuilder<()>| {
            b.property("CanQuit").get(|_, _| Ok(false));
            b.property("CanRaise").get(|_, _| Ok(false));
            b.property("HasTrackList").get(|_, _| Ok(false));
            b.property("Identity").get({
                let app_name = self.app_name.clone();
                move |_, _| Ok(app_name.clone())
            });
            b.property("SupportedUriSchemes")
                .get(|_, _| Ok(vec!["file".to_string(), "http".to_string(), "https".to_string()]));
            b.property("SupportedMimeTypes")
                .get(|_, _| Ok(vec!["audio/mpeg".to_string(), "audio/mp4".to_string(), "audio/ogg".to_string()]));
        });

        // MediaPlayer2.Player interface
        let player_iface_token = cr.register(
            "org.mpris.MediaPlayer2.Player",
            |b: &mut IfaceBuilder<()>| {
                // Methods
                b.method("Play", (), (), |_, _, _: ()| {
                    // Handle play event
                    Ok(())
                });

                b.method("Pause", (), (), |_, _, _: ()| {
                    // Handle pause event
                    Ok(())
                });

                b.method("PlayPause", (), (), |_, _, _: ()| {
                    // Handle play/pause toggle
                    Ok(())
                });

                b.method("Stop", (), (), |_, _, _: ()| {
                    // Handle stop event
                    Ok(())
                });

                b.method("Next", (), (), |_, _, _: ()| {
                    // Handle next track
                    Ok(())
                });

                b.method("Previous", (), (), |_, _, _: ()| {
                    // Handle previous track
                    Ok(())
                });

                b.method("Seek", ("offset",), (), |_, _, (offset,): (i64,)| {
                    // Handle seek
                    Ok(())
                });

                b.method(
                    "SetPosition",
                    ("track_id", "position"),
                    (),
                    |_, _, (_track_id, _position): (String, i64)| {
                        // Handle position change
                        Ok(())
                    },
                );

                // Properties
                b.property("PlaybackStatus").get({
                    let status = self
                        .playback_info
                        .as_ref()
                        .map(|info| match info.status {
                            PlaybackStatus::Playing => "Playing",
                            PlaybackStatus::Paused => "Paused",
                            PlaybackStatus::Stopped => "Stopped",
                        })
                        .unwrap_or("Stopped");
                    move |_, _| Ok(status.to_string())
                });

                b.property("LoopStatus")
                    .get({
                        let repeat = self
                            .playback_info
                            .as_ref()
                            .map(|info| match info.repeat_mode {
                                RepeatMode::None => "None",
                                RepeatMode::Track => "Track",
                                RepeatMode::List => "Playlist",
                            })
                            .unwrap_or("None");
                        move |_, _| Ok(repeat.to_string())
                    })
                    .set(|_, _, value: String| {
                        // Handle loop status change
                        Ok(Some(value))
                    });

                b.property("Rate")
                    .get({
                        let rate = self
                            .playback_info
                            .as_ref()
                            .map(|info| info.playback_rate)
                            .unwrap_or(1.0);
                        move |_, _| Ok(rate)
                    })
                    .set(|_, _, value: f64| {
                        // Handle rate change
                        Ok(Some(value))
                    });

                b.property("Shuffle")
                    .get({
                        let shuffle = self
                            .playback_info
                            .as_ref()
                            .map(|info| info.shuffle)
                            .unwrap_or(false);
                        move |_, _| Ok(shuffle)
                    })
                    .set(|_, _, value: bool| {
                        // Handle shuffle change
                        Ok(Some(value))
                    });

                b.property("Metadata").get(|_, _| {
                    let map: std::collections::HashMap<String, dbus::arg::Variant<Box<dyn dbus::arg::RefArg>>> = std::collections::HashMap::new();
                    Ok(map)
                });

                b.property("Volume")
                    .get(|_, _| Ok(1.0_f64))
                    .set(|_, _, value: f64| {
                        // Handle volume change
                        Ok(Some(value))
                    });

                b.property("Position").get({
                    let position = self
                        .playback_info
                        .as_ref()
                        .map(|info| (info.position * 1_000_000.0) as i64)
                        .unwrap_or(0);
                    move |_, _| Ok(position)
                });

                b.property("MinimumRate").get(|_, _| Ok(1.0_f64));

                b.property("MaximumRate").get(|_, _| Ok(1.0_f64));

                b.property("CanGoNext").get(|_, _| Ok(true));

                b.property("CanGoPrevious").get(|_, _| Ok(true));

                b.property("CanPlay").get(|_, _| Ok(true));

                b.property("CanPause").get(|_, _| Ok(true));

                b.property("CanSeek").get(|_, _| Ok(true));

                b.property("CanControl").get(|_, _| Ok(true));
            },
        );

        cr.insert(
            "/org/mpris/MediaPlayer2",
            &[iface_token, player_iface_token],
            (),
        );

        self.connection = Some(conn);
        self.crossroads = Some(Arc::new(Mutex::new(cr)));

        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn create_metadata_dict(
        &self,
    ) -> HashMap<String, dbus::arg::Variant<Box<dyn dbus::arg::RefArg>>> {
        use dbus::arg::Variant;

        let mut metadata = HashMap::new();

        if let Some(meta) = &self.metadata {
            metadata.insert(
                "mpris:trackid".to_string(),
                Variant(Box::new(format!("/org/mpris/MediaPlayer2/Track/{}", 1))
                    as Box<dyn dbus::arg::RefArg>),
            );

            metadata.insert(
                "xesam:title".to_string(),
                Variant(Box::new(meta.title.clone()) as Box<dyn dbus::arg::RefArg>),
            );

            if let Some(artist) = &meta.artist {
                metadata.insert(
                    "xesam:artist".to_string(),
                    Variant(Box::new(vec![artist.clone()]) as Box<dyn dbus::arg::RefArg>),
                );
            }

            if let Some(album) = &meta.album {
                metadata.insert(
                    "xesam:album".to_string(),
                    Variant(Box::new(album.clone()) as Box<dyn dbus::arg::RefArg>),
                );
            }

            if let Some(album_artist) = &meta.album_artist {
                metadata.insert(
                    "xesam:albumArtist".to_string(),
                    Variant(Box::new(vec![album_artist.clone()]) as Box<dyn dbus::arg::RefArg>),
                );
            }

            if let Some(duration) = meta.duration {
                metadata.insert(
                    "mpris:length".to_string(),
                    Variant(Box::new((duration * 1_000_000.0) as i64) as Box<dyn dbus::arg::RefArg>)
                );
            }

            let artwork_url = meta.artwork_url.clone().or_else(|| {
                let file = self.artwork_file.as_ref()?;
                tauri::Url::from_file_path(file.path())
                    .ok()
                    .map(|url| url.to_string())
            });
            if let Some(artwork_url) = artwork_url {
                metadata.insert(
                    "mpris:artUrl".to_string(),
                    Variant(Box::new(artwork_url) as Box<dyn dbus::arg::RefArg>),
                );
            }
        }

        metadata
    }
}

impl super::MediaController for LinuxMediaController {
    fn initialize_session(
        &mut self,
        app_id: String,
        app_name: String,
    ) -> Result<(), Box<dyn StdError>> {
        self.app_id = app_id;
        self.app_name = app_name;

        #[cfg(target_os = "linux")]
        {
            self.setup_mpris()?;
        }

        Ok(())
    }

    fn set_metadata(&mut self, metadata: MediaMetadata) -> Result<(), Box<dyn StdError>> {
        self.artwork_file = metadata
            .artwork_data
            .as_deref()
            .filter(|_| metadata.artwork_url.is_none())
            .and_then(|data| {
                let mut file = tempfile::Builder::new()
                    .prefix("mpris-artwork-")
                    .suffix(".jpg")
                    .tempfile()
                    .ok()?;
                file.write_all(data).ok()?;
                Some(file)
            });
        self.metadata = Some(metadata);

        #[cfg(target_os = "linux")]
        {
            // Send PropertiesChanged signal
            if let Some(conn) = &self.connection {
                let msg = dbus::Message::signal(
                    &dbus::Path::from("/org/mpris/MediaPlayer2"),
                    &"org.freedesktop.DBus.Properties".into(),
                    &"PropertiesChanged".into(),
                )
                .append1("org.mpris.MediaPlayer2.Player")
                .append2(
                    vec![("Metadata".to_string(), dbus::arg::Variant(Box::new(self.create_metadata_dict()) as Box<dyn dbus::arg::RefArg>))]
                        .into_iter()
                        .collect::<HashMap<_, _>>(),
                    Vec::<String>::new(),
                );

                let _ = conn.send(msg);
            }
        }

        Ok(())
    }

    fn set_playback_info(&mut self, info: PlaybackInfo) -> Result<(), Box<dyn StdError>> {
        self.playback_info = Some(info.clone());

        #[cfg(target_os = "linux")]
        {
            // Send PropertiesChanged signal for playback status
            if let Some(conn) = &self.connection {
                let status = match info.status {
                    PlaybackStatus::Playing => "Playing",
                    PlaybackStatus::Paused => "Paused",
                    PlaybackStatus::Stopped => "Stopped",
                };

                let mut changed: HashMap<String, dbus::arg::Variant<Box<dyn dbus::arg::RefArg>>> = HashMap::new();
                changed.insert("PlaybackStatus".to_string(), dbus::arg::Variant(Box::new(status.to_string()) as Box<dyn dbus::arg::RefArg>));
                changed.insert(
                    "Position".to_string(),
                    dbus::arg::Variant(Box::new((info.position * 1_000_000.0) as i64) as Box<dyn dbus::arg::RefArg>),
                );
                changed.insert("Rate".to_string(), dbus::arg::Variant(Box::new(info.playback_rate) as Box<dyn dbus::arg::RefArg>));
                changed.insert("Shuffle".to_string(), dbus::arg::Variant(Box::new(info.shuffle) as Box<dyn dbus::arg::RefArg>));

                let loop_status = match info.repeat_mode {
                    RepeatMode::None => "None",
                    RepeatMode::Track => "Track",
                    RepeatMode::List => "Playlist",
                };
                changed.insert("LoopStatus".to_string(), dbus::arg::Variant(Box::new(loop_status.to_string()) as Box<dyn dbus::arg::RefArg>));

                let msg = dbus::Message::signal(
                    &dbus::Path::from("/org/mpris/MediaPlayer2"),
                    &"org.freedesktop.DBus.Properties".into(),
                    &"PropertiesChanged".into(),
                )
                .append1("org.mpris.MediaPlayer2.Player")
                .append2(changed, Vec::<String>::new());

                let _ = conn.send(msg);
            }
        }

        Ok(())
    }

    fn set_playback_status(&mut self, status: PlaybackStatus) -> Result<(), Box<dyn StdError>> {
        if let Some(mut info) = self.playback_info.clone() {
            info.status = status;
            self.set_playback_info(info)?;
        }
        Ok(())
    }

    fn set_position(&mut self, position: f64) -> Result<(), Box<dyn StdError>> {
        if let Some(mut info) = self.playback_info.clone() {
            info.position = position;
            self.set_playback_info(info)?;
        }
        Ok(())
    }

    fn clear_metadata(&mut self) -> Result<(), Box<dyn StdError>> {
        self.metadata = None;
        self.artwork_file = None;

        #[cfg(target_os = "linux")]
        {
            // Send empty metadata
            if let Some(conn) = &self.connection {
                let msg = dbus::Message::signal(
                    &dbus::Path::from("/org/mpris/MediaPlayer2"),
                    &"org.freedesktop.DBus.Properties".into(),
                    &"PropertiesChanged".into(),
                )
                .append1("org.mpris.MediaPlayer2.Player")
                .append2(
                    vec![("Metadata".to_string(), dbus::arg::Variant(Box::new(HashMap::<String, dbus::arg::Variant<Box<dyn dbus::arg::RefArg>>>::new()) as Box<dyn dbus::arg::RefArg>))]
                        .into_iter()
                        .collect::<HashMap<_, _>>(),
                    Vec::<String>::new(),
                );

                let _ = conn.send(msg);
            }
        }

        Ok(())
    }

    fn set_event_handler(&mut self, handler: Box<dyn Fn(MediaControlEvent) + Send>) {
        self.event_handler = Some(handler);
        // Note: Actual DBus signal handling would be set up in setup_mpris
    }

    fn get_metadata(&self) -> Result<Option<MediaMetadata>, Box<dyn StdError>> {
        // Linux'ta DBus üzerinden diğer media player'lardan bilgi almak için
        // org.mpris.MediaPlayer2.* servislerini sorgulamamız gerekiyor
        #[cfg(target_os = "linux")]
        {
            if let Some(conn) = &self.connection {
                // List all MPRIS players
                let proxy = conn.with_proxy(
                    "org.freedesktop.DBus",
                    "/",
                    std::time::Duration::from_millis(500),
                );
                let names_result: Result<(Vec<String>,), dbus::Error> =
                    proxy.method_call("org.freedesktop.DBus", "ListNames", ());
                if let Ok((names,)) = names_result {
                    for name in names {
                        if name.starts_with("org.mpris.MediaPlayer2.")
                            && !name.contains(&self.app_id)
                        {
                            // Found another media player, try to get its metadata
                            let player_proxy = conn.with_proxy(
                                &name,
                                "/org/mpris/MediaPlayer2",
                                std::time::Duration::from_millis(500),
                            );

                            use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
                            if let Ok(metadata) = player_proxy.get::<dbus::arg::PropMap>(
                                "org.mpris.MediaPlayer2.Player",
                                "Metadata",
                            )
                            {
                                let mut title = None;
                                let mut artist = None;
                                let mut album = None;
                                let mut artwork_url = None;

                                for (key, value) in metadata {
                                    match key.as_str() {
                                        "xesam:title" => {
                                            if let Some(v) = value.0.as_str() {
                                                title = Some(v.to_string());
                                            }
                                        }
                                        "xesam:artist" => {
                                            if let Some(mut arr) = value.0.as_iter() {
                                                if let Some(first) = arr.next() {
                                                    if let Some(v) = first.as_str() {
                                                        artist = Some(v.to_string());
                                                    }
                                                }
                                            }
                                        }
                                        "xesam:album" => {
                                            if let Some(v) = value.0.as_str() {
                                                album = Some(v.to_string());
                                            }
                                        }
                                        "mpris:artUrl" => {
                                            if let Some(v) = value.0.as_str() {
                                                artwork_url = Some(v.to_string());
                                            }
                                        }
                                        _ => {}
                                    }
                                }

                                if title.is_some() || artist.is_some() {
                                    return Ok(Some(MediaMetadata {
                                        title: title.unwrap_or_else(|| "Unknown".to_string()),
                                        artist,
                                        album,
                                        album_artist: None,
                                        artwork_url,
                                        artwork_data: None, // MPRIS doesn't provide raw data
                                        duration: None,
                                    }));
                                }
                            }
                        }
                    }
                }
            }
        }

        // Fall back to our own metadata
        Ok(self.metadata.clone())
    }

    fn get_playback_info(&self) -> Result<Option<PlaybackInfo>, Box<dyn StdError>> {
        Ok(self.playback_info.clone())
    }

    fn get_playback_status(&self) -> Result<PlaybackStatus, Box<dyn StdError>> {
        Ok(self
            .playback_info
            .as_ref()
            .map(|info| info.status)
            .unwrap_or(PlaybackStatus::Stopped))
    }

    fn get_position(&self) -> Result<f64, Box<dyn StdError>> {
        Ok(self
            .playback_info
            .as_ref()
            .map(|info| info.position)
            .unwrap_or(0.0))
    }

    fn is_enabled(&self) -> Result<bool, Box<dyn StdError>> {
        Ok(self.connection.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::super::MediaController;
    use super::{LinuxMediaController, MediaMetadata};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use tauri::Url;

    fn metadata_with_artwork(data: &[u8]) -> MediaMetadata {
        MediaMetadata {
            title: "Track".into(),
            artist: None,
            album: None,
            album_artist: None,
            duration: None,
            artwork_url: None,
            artwork_data: Some(data.to_vec()),
        }
    }

    fn artwork_path(controller: &LinuxMediaController) -> PathBuf {
        let metadata = controller.create_metadata_dict();
        let url = metadata["mpris:artUrl"].0.as_str().unwrap();
        Url::parse(url).unwrap().to_file_path().unwrap()
    }

    #[test]
    fn artwork_file_lives_with_its_published_metadata() {
        let mut first = LinuxMediaController::new();
        let mut second = LinuxMediaController::new();
        let app_id = format!("artwork-test-{}", std::process::id());
        first.app_id = app_id.clone();
        second.app_id = app_id;

        first.set_metadata(metadata_with_artwork(b"first")).unwrap();
        let first_path = artwork_path(&first);
        second
            .set_metadata(metadata_with_artwork(b"second"))
            .unwrap();
        let second_path = artwork_path(&second);

        assert_ne!(first_path, second_path);
        assert_eq!(artwork_path(&first), first_path);
        assert_eq!(fs::read(&first_path).unwrap(), b"first");
        assert_eq!(fs::read(&second_path).unwrap(), b"second");
        assert_eq!(
            fs::metadata(&first_path).unwrap().permissions().mode() & 0o077,
            0
        );

        first.set_metadata(metadata_with_artwork(b"next")).unwrap();
        let next_path = artwork_path(&first);
        assert_ne!(first_path, next_path);
        assert!(!first_path.exists());
        assert_eq!(fs::read(&next_path).unwrap(), b"next");

        first.clear_metadata().unwrap();
        assert!(!next_path.exists());
        assert!(first.create_metadata_dict().is_empty());
        assert_eq!(fs::read(&second_path).unwrap(), b"second");

        drop(second);
        assert!(!second_path.exists());
    }

    #[test]
    fn explicit_artwork_url_takes_precedence_over_raw_bytes() {
        let mut controller = LinuxMediaController::new();
        let mut metadata = metadata_with_artwork(b"raw");
        let url = "https://example.com/cover.jpg";
        metadata.artwork_url = Some(url.into());

        controller.set_metadata(metadata).unwrap();

        let properties = controller.create_metadata_dict();
        assert_eq!(properties["mpris:artUrl"].0.as_str(), Some(url));
    }
}
