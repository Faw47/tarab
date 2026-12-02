use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::fs;
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tauri::async_runtime::spawn_blocking;

use crate::database::get_app_data_dir;
use crate::file_ops::replace_file_atomically;

// Leave room for large queues of path-based IDs, including older inline queues.
const MAX_STORE_BYTES: usize = 16 * 1024 * 1024;
const STORE_SIZE_ERROR: &str = "Store exceeds the allowed size";

pub type SharedFixedStore = Arc<Mutex<()>>;

pub fn create_fixed_store() -> SharedFixedStore {
    Arc::new(Mutex::new(()))
}

fn store_path(store: &str) -> Result<PathBuf, String> {
    let name = match store {
        "settings" => "settings.json",
        "player" => "tarab-player.dat",
        // The queue has its own file so frequent position saves do not rewrite it.
        "player-queue" => "tarab-player-queue.dat",
        _ => return Err("Unsupported store".to_string()),
    };
    Ok(get_app_data_dir()?.join(name))
}

fn read_store(path: &Path) -> Result<Map<String, Value>, String> {
    let file = fs::File::open(path).or_else(|error| {
        // A save interrupted by an older Windows release may have left only the backup.
        if error.kind() == io::ErrorKind::NotFound {
            fs::File::open(path.with_extension("bak"))
        } else {
            Err(error)
        }
    });
    let file = match file {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => return Err(format!("Failed to open store: {error}")),
    };
    let metadata = file
        .metadata()
        .map_err(|error| format!("Failed to inspect store: {error}"))?;
    if !metadata.is_file() {
        return Err("Store path is not a regular file".to_string());
    }
    if metadata.len() > MAX_STORE_BYTES as u64 {
        return Err(STORE_SIZE_ERROR.to_string());
    }

    // Keep the read bounded even if the file grows after the metadata check.
    let mut bytes = Vec::new();
    file.take(MAX_STORE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Failed to read store: {error}"))?;
    if bytes.len() > MAX_STORE_BYTES {
        return Err(STORE_SIZE_ERROR.to_string());
    }
    serde_json::from_slice(&bytes).map_err(|error| format!("Failed to parse store: {error}"))
}

struct BoundedStoreWriter<W> {
    inner: W,
    remaining: usize,
}

impl<W: Write> Write for BoundedStoreWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(io::Error::other(STORE_SIZE_ERROR));
        }
        let written = self.inner.write(bytes)?;
        self.remaining -= written;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn write_store(path: &Path, values: &Map<String, Value>) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "Store path has no parent".to_string())?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("Failed to create store folder: {}", error))?;
    let name = path
        .file_name()
        .ok_or_else(|| "Store path has no file name".to_string())?;
    let resolved = fs::canonicalize(parent)
        .map_err(|error| format!("Failed to resolve store folder: {error}"))?
        .join(name);
    replace_file_atomically(&resolved, false, |file| {
        let mut writer = BoundedStoreWriter {
            inner: BufWriter::new(file),
            remaining: MAX_STORE_BYTES,
        };
        serde_json::to_writer(&mut writer, values)
            .map_err(|error| format!("Failed to write store: {error}"))?;
        writer
            .flush()
            .map_err(|error| format!("Failed to flush staged store: {error}"))
    })
}

pub(crate) fn checkpoint_playback_position(
    state: &SharedFixedStore,
    track_id: &str,
    position: f64,
) -> Result<(), String> {
    // A pending store write should only delay native shutdown briefly. Any later renderer
    // writes can still finish and save a more complete queue and session together.
    let Some(_guard) = state.try_lock_for(Duration::from_millis(100)) else {
        return Ok(());
    };
    write_exit_checkpoint(&store_path("player")?, track_id, position)
}

fn write_exit_checkpoint(path: &Path, track_id: &str, position: f64) -> Result<(), String> {
    if !position.is_finite() || position < 0.0 {
        return Ok(());
    }
    let mut values = read_store(path)?;
    let Some(session) = values
        .get_mut("player-state")
        .and_then(Value::as_object_mut)
    else {
        return Ok(());
    };
    // The audio thread knows the active position. The renderer still owns the saved queue.
    if session.get("currentTrackId").and_then(Value::as_str) != Some(track_id) {
        return Ok(());
    }
    if session.get("currentTime").and_then(Value::as_f64) != Some(position) {
        session.insert("currentTime".into(), Value::from(position));
        write_store(path, &values)?;
    }
    Ok(())
}

#[tauri::command]
pub async fn fixed_store_get(
    store: String,
    key: String,
    state: tauri::State<'_, SharedFixedStore>,
) -> Result<Option<Value>, String> {
    read_fixed_store_key(store, key, state.inner()).await
}

pub(crate) async fn read_fixed_store_key(
    store: String,
    key: String,
    state: &SharedFixedStore,
) -> Result<Option<Value>, String> {
    let state = state.clone();
    spawn_blocking(move || {
        let _guard = state.lock();
        Ok(read_store(&store_path(&store)?)?.remove(&key))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn fixed_store_set(
    store: String,
    key: String,
    value: Value,
    state: tauri::State<'_, SharedFixedStore>,
) -> Result<(), String> {
    let state = state.inner().clone();
    spawn_blocking(move || {
        let _guard = state.lock();
        let path = store_path(&store)?;
        let mut values = read_store(&path)?;
        values.insert(key, value);
        write_store(&path, &values)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn fixed_store_remove(
    store: String,
    key: String,
    state: tauri::State<'_, SharedFixedStore>,
) -> Result<(), String> {
    let state = state.inner().clone();
    spawn_blocking(move || {
        let _guard = state.lock();
        let path = store_path(&store)?;
        let mut values = read_store(&path)?;
        values.remove(&key);
        write_store(&path, &values)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    const STORE_LIMIT: usize = 16 * 1024 * 1024;

    fn test_store_path() -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("tarab-fixed-store-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).expect("create test store folder");
        root.join("settings.json")
    }

    #[test]
    fn fixed_store_round_trip_replaces_the_existing_file() {
        let path = test_store_path();
        fs::write(&path, b"{}").expect("write existing store");
        let mut values = Map::new();
        values.insert(
            "settings".to_string(),
            serde_json::json!({ "theme": "default" }),
        );

        write_store(&path, &values).expect("write store");
        let restored = read_store(&path).expect("read store");

        assert_eq!(restored, values);
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        fs::remove_dir_all(path.parent().unwrap()).expect("remove test store folder");
    }

    #[test]
    fn exit_checkpoint_updates_only_the_position_of_the_saved_track() {
        let path = test_store_path();
        let original = serde_json::json!({
            "player-state": {
                "version": 3,
                "revision": 12,
                "currentTrackId": "song.flac",
                "currentTime": 17.0,
                "queueIndex": 2,
                "wasPlaying": false,
            },
        });
        write_store(&path, original.as_object().unwrap()).unwrap();

        write_exit_checkpoint(&path, "another.flac", 44.5).unwrap();
        write_exit_checkpoint(&path, "song.flac", f64::NAN).unwrap();
        assert_eq!(read_store(&path).unwrap(), *original.as_object().unwrap());

        write_exit_checkpoint(&path, "song.flac", 44.5).unwrap();
        let mut expected = original;
        expected["player-state"]["currentTime"] = serde_json::json!(44.5);
        assert_eq!(read_store(&path).unwrap(), *expected.as_object().unwrap());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn fixed_store_rejects_an_oversized_file() {
        let path = test_store_path();
        let mut bytes = vec![b' '; STORE_LIMIT + 1];
        bytes[..2].copy_from_slice(b"{}");
        fs::write(&path, bytes).expect("write oversized fixture");

        let result = read_store(&path);

        fs::remove_dir_all(path.parent().unwrap()).expect("remove test store folder");
        assert!(result.unwrap_err().contains("exceeds the allowed size"));
    }

    #[test]
    fn fixed_store_rejects_oversized_serialization_and_keeps_the_previous_file() {
        let path = test_store_path();
        let original = br#"{"settings":{"theme":"default"}}"#;
        fs::write(&path, original).expect("write existing store");
        let mut values = Map::new();
        values.insert(
            "escaped".to_string(),
            Value::String("\\".repeat(STORE_LIMIT / 2)),
        );

        let result = write_store(&path, &values);
        let persisted = fs::read(&path).expect("read previous store");
        let file_count = fs::read_dir(path.parent().unwrap()).unwrap().count();

        fs::remove_dir_all(path.parent().unwrap()).expect("remove test store folder");
        assert!(result.unwrap_err().contains("exceeds the allowed size"));
        assert_eq!(persisted, original);
        assert_eq!(file_count, 1);
    }

    #[test]
    fn fixed_store_keeps_the_destination_on_replacement_failure() {
        let path = test_store_path();
        // A file cannot atomically replace an existing directory.
        fs::create_dir(&path).expect("create directory at the destination");
        fs::write(path.join("original"), b"last-good").expect("write destination contents");

        let result = write_store(&path, &Map::new());
        let persisted = fs::read(path.join("original"));
        let file_count = fs::read_dir(path.parent().unwrap()).unwrap().count();

        fs::remove_dir_all(path.parent().unwrap()).expect("remove test store folder");
        assert!(result.is_err());
        assert_eq!(persisted.unwrap(), b"last-good");
        assert_eq!(file_count, 1);
    }

    #[test]
    fn fixed_store_recovers_a_legacy_backup_when_the_primary_is_missing() {
        let path = test_store_path();
        let backup = path.with_extension("bak");
        let original = br#"{"settings":{"theme":"default"}}"#;
        fs::write(&backup, original).expect("write legacy backup");

        let recovered = read_store(&path).expect("read legacy backup");
        assert_eq!(
            recovered.get("settings"),
            Some(&serde_json::json!({ "theme": "default" }))
        );
        assert!(!path.exists());
        assert_eq!(fs::read(&backup).unwrap(), original);

        write_store(&path, &Map::new()).expect("write primary store");
        assert!(read_store(&path).unwrap().is_empty());
        fs::remove_dir_all(path.parent().unwrap()).expect("remove test store folder");
    }
}
