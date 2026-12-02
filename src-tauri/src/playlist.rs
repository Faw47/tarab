use crate::database::{DbPlaylist, DbTrack, SharedDatabase};
use crate::file_ops::{ensure_existing_path_allowed, SharedLibraryRoots};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{Emitter, Manager};
use walkdir::WalkDir;

pub struct PlaylistGuard {
    lock: Mutex<VecDeque<AppliedPlaylistMutation>>,
}

struct AppliedPlaylistMutation {
    operation: &'static str,
    playlist_id: String,
    id: String,
    payload_hash: [u8; 32],
    detail: Option<PlaylistDetail>,
}

pub type SharedPlaylistGuard = Arc<PlaylistGuard>;

pub fn create_playlist_guard() -> SharedPlaylistGuard {
    Arc::new(PlaylistGuard {
        lock: Mutex::new(VecDeque::new()),
    })
}

impl PlaylistGuard {
    fn apply_track_mutation(
        &self,
        db: &SharedDatabase,
        operation: &'static str,
        playlist_id: &str,
        mutation_id: &str,
        payload: &[&[String]],
        apply: impl FnOnce() -> Result<(), String>,
    ) -> Result<PlaylistDetail, String> {
        const MAX_RECENT_MUTATIONS: usize = 256;
        let id = mutation_id.trim();
        if id.is_empty() || id.len() > 128 {
            return Err("mutationId must contain 1 to 128 characters".to_string());
        }
        let payload_bytes = serde_json::to_vec(payload).map_err(|error| error.to_string())?;
        let payload_hash: [u8; 32] = Sha256::digest(payload_bytes).into();

        let mut recent = self.lock.lock();
        let mutation_index = recent.iter().position(|mutation| {
            mutation.operation == operation
                && mutation.playlist_id == playlist_id
                && mutation.id == id
        });
        let mutation = if let Some(index) = mutation_index {
            &mut recent[index]
        } else {
            apply()?;
            if recent.len() >= MAX_RECENT_MUTATIONS {
                recent.pop_front();
            }
            // Record the committed write before loading its detail, which can fail independently.
            recent.push_back(AppliedPlaylistMutation {
                operation,
                playlist_id: playlist_id.to_string(),
                id: id.to_string(),
                payload_hash,
                detail: None,
            });
            let index = recent.len() - 1;
            &mut recent[index]
        };

        if mutation.payload_hash != payload_hash {
            return Err("mutationId was already used with a different payload".to_string());
        }
        if let Some(detail) = &mutation.detail {
            return Ok(detail.clone());
        }

        let detail = get_playlist_detail_internal(db, playlist_id)?;
        mutation.detail = Some(detail.clone());
        Ok(detail)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase")]
pub enum PlaylistType {
    #[serde(alias = "manual")]
    Manual,
    #[serde(alias = "smart")]
    Smart,
    #[serde(alias = "folderSync")]
    FolderSync,
}

impl PlaylistType {
    fn as_db_value(&self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Smart => "smart",
            Self::FolderSync => "foldersync",
        }
    }

    fn from_db_value(value: &str) -> Self {
        match value.to_lowercase().as_str() {
            "manual" => Self::Manual,
            "smart" => Self::Smart,
            "foldersync" | "folder_sync" | "folder" => Self::FolderSync,
            _ => Self::Manual,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
pub enum SmartPlaylistRule {
    #[serde(alias = "recentlyAdded")]
    RecentlyAdded { days: u32 },
    #[serde(alias = "mostPlayed")]
    MostPlayed { min_plays: u32 },
    #[serde(alias = "topRated")]
    TopRated { min_rating: u8 },
    #[serde(alias = "byArtist")]
    ByArtist { artist: String },
    #[serde(alias = "byAlbum")]
    ByAlbum { album: String },
    #[serde(alias = "byGenre")]
    ByGenre { genre: String },
    #[serde(alias = "byYear")]
    ByYear { start_year: u32, end_year: u32 },
    #[serde(alias = "longerThan")]
    LongerThan { seconds: u32 },
    #[serde(alias = "shorterThan")]
    ShorterThan { seconds: u32 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub playlist_type: PlaylistType,
    pub track_ids: Vec<String>,
    pub smart_rules: Option<Vec<SmartPlaylistRule>>,
    pub folder_path: Option<String>,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default)]
    pub is_pinned: bool,
    #[serde(default)]
    pub pinned_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistSummary {
    pub id: String,
    pub name: String,
    pub playlist_type: PlaylistType,
    pub track_count: usize,
    pub missing_count: usize,
    pub smart_rules: Option<Vec<SmartPlaylistRule>>,
    pub folder_path: Option<String>,
    pub created_at: u64,
    pub updated_at: u64,
    pub is_pinned: bool,
    pub pinned_at: Option<u64>,
    pub last_synced_at: Option<u64>,
    pub sync_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistEntry {
    pub track_id: String,
    pub position: usize,
    pub available: bool,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration: Option<f64>,
    pub file_path: Option<String>,
    pub has_cover_art: bool,
    pub cover_art_hash: Option<String>,
    pub blurhash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistDetail {
    #[serde(flatten)]
    pub summary: PlaylistSummary,
    pub track_ids: Vec<String>,
    pub entries: Vec<PlaylistEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyPlaylistsData {
    playlists: Vec<Playlist>,
    track_stats: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone)]
enum PlaylistLoadStatus {
    Clean,
    Recovered {
        source: String,
        message: String,
    },
    Corrupt {
        reason: String,
        attempted_recovery: bool,
        recovered_from: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlaylistRecoveredEvent {
    source: String,
    message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlaylistCorruptEvent {
    reason: String,
    attempted_recovery: bool,
    recovered_from: Option<String>,
}

fn get_playlists_path(app: &tauri::AppHandle) -> PathBuf {
    let app_dir = app
        .path()
        .app_data_dir()
        .unwrap_or_else(|_| PathBuf::from("."));
    let _ = fs::create_dir_all(&app_dir);
    app_dir.join("playlists.json")
}

fn backup_path(path: &Path, idx: usize) -> PathBuf {
    PathBuf::from(format!("{}.bak.{}", path.to_string_lossy(), idx))
}

fn emit_playlist_load_event(app: &tauri::AppHandle, status: &PlaylistLoadStatus) {
    match status {
        PlaylistLoadStatus::Recovered { source, message } => {
            let _ = app.emit(
                "playlists-recovered",
                PlaylistRecoveredEvent {
                    source: source.clone(),
                    message: message.clone(),
                },
            );
        }
        PlaylistLoadStatus::Corrupt {
            reason,
            attempted_recovery,
            recovered_from,
        } => {
            let _ = app.emit(
                "playlists-corrupt",
                PlaylistCorruptEvent {
                    reason: reason.clone(),
                    attempted_recovery: *attempted_recovery,
                    recovered_from: recovered_from.clone(),
                },
            );
        }
        PlaylistLoadStatus::Clean => {}
    }
}

fn try_recover_from_backups(
    path: &Path,
    reason: String,
) -> (LegacyPlaylistsData, PlaylistLoadStatus) {
    for idx in 1..=3 {
        let bak = backup_path(path, idx);
        if !bak.exists() {
            continue;
        }
        let Ok(content) = fs::read_to_string(&bak) else {
            continue;
        };
        let Ok(data) = serde_json::from_str::<LegacyPlaylistsData>(&content) else {
            continue;
        };
        return (
            data,
            PlaylistLoadStatus::Recovered {
                source: bak
                    .file_name()
                    .map(|v| v.to_string_lossy().to_string())
                    .unwrap_or_else(|| format!("backup #{}", idx)),
                message: format!("Recovered playlists from backup after failure: {}", reason),
            },
        );
    }

    (
        LegacyPlaylistsData::default(),
        PlaylistLoadStatus::Corrupt {
            reason,
            attempted_recovery: true,
            recovered_from: None,
        },
    )
}

fn load_legacy_playlists_data(app: &tauri::AppHandle) -> (LegacyPlaylistsData, PlaylistLoadStatus) {
    let path = get_playlists_path(app);
    if !path.exists() {
        return (LegacyPlaylistsData::default(), PlaylistLoadStatus::Clean);
    }

    let content = match fs::read_to_string(&path) {
        Ok(value) => value,
        Err(err) => {
            return try_recover_from_backups(
                &path,
                format!("Failed to read playlists file {}: {}", path.display(), err),
            );
        }
    };

    match serde_json::from_str::<LegacyPlaylistsData>(&content) {
        Ok(data) => (data, PlaylistLoadStatus::Clean),
        Err(err) => try_recover_from_backups(
            &path,
            format!("Failed to parse playlists file {}: {}", path.display(), err),
        ),
    }
}

fn now_millis_u64() -> Result<u64, String> {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("System clock error: {}", e))?
        .as_millis();
    u64::try_from(millis).map_err(|_| "Timestamp overflow".to_string())
}

fn next_playlist_id() -> Result<String, String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("System clock error: {}", e))?
        .as_nanos();
    Ok(format!("pl_{}", nanos))
}

fn to_i64(timestamp: u64) -> i64 {
    i64::try_from(timestamp).unwrap_or(i64::MAX)
}

fn to_u64(timestamp: i64) -> u64 {
    if timestamp <= 0 {
        0
    } else {
        u64::try_from(timestamp).unwrap_or(u64::MAX)
    }
}

#[cfg(windows)]
fn normalize_path(path: &str) -> String {
    path.replace('\\', "/")
}

#[cfg(not(windows))]
fn normalize_path(path: &str) -> String {
    path.to_string()
}

#[cfg(windows)]
fn normalize_path_for_folder_match(path: &str) -> String {
    normalize_path(path).to_lowercase()
}

#[cfg(not(windows))]
fn normalize_path_for_folder_match(path: &str) -> String {
    normalize_path(path)
}

fn serialize_rules(rules: &Option<Vec<SmartPlaylistRule>>) -> Option<String> {
    rules.as_ref().and_then(|r| serde_json::to_string(r).ok())
}

fn deserialize_rules(raw: &Option<String>) -> Option<Vec<SmartPlaylistRule>> {
    raw.as_ref()
        .and_then(|value| serde_json::from_str::<Vec<SmartPlaylistRule>>(value).ok())
}

fn validate_smart_rules(rules: &[SmartPlaylistRule]) -> Result<(), String> {
    if rules
        .iter()
        .any(|rule| matches!(rule, SmartPlaylistRule::ByGenre { genre } if genre.trim().is_empty()))
    {
        Err("Genre is required for a By Genre rule.".to_string())
    } else {
        Ok(())
    }
}

fn to_entry(track: &DbTrack, position: usize) -> PlaylistEntry {
    PlaylistEntry {
        track_id: track.id.clone(),
        position,
        available: Path::new(&track.file_path).exists(),
        title: Some(track.title.clone()),
        artist: Some(track.artist.clone()),
        album: Some(track.album.clone()),
        duration: Some(track.duration),
        file_path: Some(track.file_path.clone()),
        has_cover_art: track.has_cover_art,
        cover_art_hash: track.cover_art_hash.clone(),
        blurhash: track.blurhash.clone(),
    }
}

fn to_summary_from_detail(detail: &PlaylistDetail) -> PlaylistSummary {
    detail.summary.clone()
}

fn track_matches_rule(track: &DbTrack, rule: &SmartPlaylistRule, now_ms: i64) -> bool {
    match rule {
        SmartPlaylistRule::RecentlyAdded { days } => {
            let cutoff = now_ms - (*days as i64 * 24 * 60 * 60 * 1000);
            track.date_added >= cutoff
        }
        SmartPlaylistRule::MostPlayed { min_plays } => track.play_count >= *min_plays as i32,
        SmartPlaylistRule::TopRated { min_rating } => {
            track.rating.unwrap_or(0) >= *min_rating as i32
        }
        SmartPlaylistRule::ByArtist { artist } => {
            let needle = artist.trim().to_lowercase();
            !needle.is_empty() && track.artist.to_lowercase().contains(&needle)
        }
        SmartPlaylistRule::ByAlbum { album } => {
            let needle = album.trim().to_lowercase();
            !needle.is_empty() && track.album.to_lowercase().contains(&needle)
        }
        SmartPlaylistRule::ByGenre { genre } => {
            let needle = genre.trim().to_lowercase();
            !needle.is_empty()
                && track
                    .genres
                    .iter()
                    .any(|value| value.trim().to_lowercase() == needle)
        }
        SmartPlaylistRule::ByYear {
            start_year,
            end_year,
        } => track
            .year
            .map(|year| year >= *start_year as i32 && year <= *end_year as i32)
            .unwrap_or(false),
        SmartPlaylistRule::LongerThan { seconds } => track.duration >= *seconds as f64,
        SmartPlaylistRule::ShorterThan { seconds } => track.duration <= *seconds as f64,
    }
}

fn resolve_smart_tracks(all_tracks: &[DbTrack], rules: &[SmartPlaylistRule]) -> Vec<DbTrack> {
    let now_ms = to_i64(now_millis_u64().unwrap_or(0));
    all_tracks
        .iter()
        .filter(|track| {
            rules
                .iter()
                .all(|rule| track_matches_rule(track, rule, now_ms))
        })
        .cloned()
        .collect()
}

fn resolve_folder_tracks(all_tracks: &[DbTrack], folder_path: &str) -> Vec<DbTrack> {
    let normalized_folder = normalize_path_for_folder_match(folder_path)
        .trim_end_matches('/')
        .to_string();
    if normalized_folder.is_empty() {
        return Vec::new();
    }

    all_tracks
        .iter()
        .filter(|track| {
            let track_path = normalize_path_for_folder_match(&track.file_path);
            track_path == normalized_folder
                || track_path.starts_with(&format!("{}/", normalized_folder))
        })
        .cloned()
        .collect()
}

/// Loads the whole tracks table once per call site; smart and folder playlists share it.
fn cached_all_tracks<'a>(
    db: &SharedDatabase,
    cache: &'a mut Option<Vec<DbTrack>>,
) -> Result<&'a [DbTrack], String> {
    if cache.is_none() {
        *cache = Some(db.get_all_tracks().map_err(|e| e.to_string())?);
    }
    Ok(cache.as_deref().unwrap_or_default())
}

fn build_detail_from_record(
    db: &SharedDatabase,
    record: &DbPlaylist,
    all_tracks: &mut Option<Vec<DbTrack>>,
) -> Result<PlaylistDetail, String> {
    let playlist_type = PlaylistType::from_db_value(&record.playlist_type);
    let smart_rules = deserialize_rules(&record.smart_rules);

    let (track_ids, entries, computed_sync_error): (
        Vec<String>,
        Vec<PlaylistEntry>,
        Option<String>,
    ) = match playlist_type {
        PlaylistType::Manual => {
            let track_rows = db
                .get_playlist_track_entries(&record.id)
                .map_err(|e| e.to_string())?;
            let track_ids = track_rows
                .iter()
                .map(|entry| entry.track_id.clone())
                .collect::<Vec<_>>();
            let tracks = db
                .get_tracks_by_ids(&track_ids)
                .map_err(|e| e.to_string())?;
            let track_map: HashMap<String, DbTrack> = tracks
                .into_iter()
                .map(|track| (track.id.clone(), track))
                .collect();
            let entries = track_rows
                .iter()
                .enumerate()
                .map(|(idx, row)| {
                    let position = if row.position > 0 {
                        row.position as usize
                    } else {
                        idx + 1
                    };

                    if let Some(track) = track_map.get(&row.track_id) {
                        to_entry(track, position)
                    } else {
                        let snapshot_file_path = row
                            .snapshot_file_path
                            .clone()
                            .map(|value| normalize_path(&value));
                        PlaylistEntry {
                            track_id: row.track_id.clone(),
                            position,
                            available: false,
                            title: row
                                .snapshot_title
                                .clone()
                                .or_else(|| Some("Unavailable track".to_string())),
                            artist: row.snapshot_artist.clone(),
                            album: row.snapshot_album.clone(),
                            duration: row.snapshot_duration,
                            file_path: snapshot_file_path,
                            has_cover_art: row.snapshot_has_cover_art,
                            cover_art_hash: row.snapshot_cover_art_hash.clone(),
                            blurhash: row.snapshot_blurhash.clone(),
                        }
                    }
                })
                .collect::<Vec<_>>();
            (track_ids, entries, None)
        }
        PlaylistType::Smart => {
            let tracks = cached_all_tracks(db, all_tracks)?;
            let resolved = resolve_smart_tracks(tracks, smart_rules.as_deref().unwrap_or_default());
            let entries = resolved
                .iter()
                .enumerate()
                .map(|(idx, track)| to_entry(track, idx + 1))
                .collect::<Vec<_>>();
            (
                entries.iter().map(|entry| entry.track_id.clone()).collect(),
                entries,
                None,
            )
        }
        PlaylistType::FolderSync => {
            let folder_path = record.folder_path.clone().unwrap_or_default();
            if folder_path.is_empty() {
                (
                    Vec::new(),
                    Vec::new(),
                    Some("Folder path is missing.".to_string()),
                )
            } else {
                let tracks = cached_all_tracks(db, all_tracks)?;
                let resolved = resolve_folder_tracks(tracks, &folder_path);
                let sync_error = if Path::new(&folder_path).is_dir() {
                    None
                } else {
                    Some("Folder is not available on disk.".to_string())
                };
                let entries = resolved
                    .iter()
                    .enumerate()
                    .map(|(idx, track)| to_entry(track, idx + 1))
                    .collect::<Vec<_>>();
                (
                    entries.iter().map(|entry| entry.track_id.clone()).collect(),
                    entries,
                    sync_error,
                )
            }
        }
    };

    let missing_count = entries.iter().filter(|entry| !entry.available).count();
    let summary = PlaylistSummary {
        id: record.id.clone(),
        name: record.name.clone(),
        playlist_type,
        track_count: entries.len(),
        missing_count,
        smart_rules,
        folder_path: record.folder_path.clone(),
        created_at: to_u64(record.created_at),
        updated_at: to_u64(record.updated_at),
        is_pinned: record.is_pinned,
        pinned_at: record.pinned_at.map(to_u64),
        last_synced_at: record.last_synced_at.map(to_u64),
        sync_error: computed_sync_error.or_else(|| record.sync_error.clone()),
    };

    Ok(PlaylistDetail {
        summary,
        track_ids,
        entries,
    })
}

fn get_playlist_detail_internal(
    db: &SharedDatabase,
    playlist_id: &str,
) -> Result<PlaylistDetail, String> {
    let record = db
        .get_playlist_by_id(playlist_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Playlist not found".to_string())?;
    build_detail_from_record(db, &record, &mut None)
}

pub fn bootstrap_playlist_storage(app: tauri::AppHandle, db: SharedDatabase) -> Result<(), String> {
    let current_count = db.get_playlist_count().map_err(|e| e.to_string())?;
    if current_count > 0 {
        return Ok(());
    }

    let path = get_playlists_path(&app);
    if !path.exists() {
        return Ok(());
    }

    let (legacy_data, status) = load_legacy_playlists_data(&app);
    emit_playlist_load_event(&app, &status);

    if legacy_data.playlists.is_empty() {
        return Ok(());
    }

    let backup_name = format!("playlists.migrated.{}.json", now_millis_u64()?);
    let backup_path = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(backup_name);
    fs::copy(&path, &backup_path)
        .map_err(|e| format!("Failed to back up legacy playlists before migration: {}", e))?;

    if let Err(err) = (|| -> Result<(), String> {
        for playlist in legacy_data.playlists {
            let record = DbPlaylist {
                id: playlist.id.clone(),
                name: playlist.name.clone(),
                playlist_type: playlist.playlist_type.as_db_value().to_string(),
                folder_path: playlist.folder_path.clone(),
                smart_rules: serialize_rules(&playlist.smart_rules),
                created_at: to_i64(playlist.created_at),
                updated_at: to_i64(playlist.updated_at),
                is_pinned: playlist.is_pinned,
                pinned_at: playlist.pinned_at.map(to_i64),
                last_synced_at: None,
                sync_error: None,
            };
            db.create_playlist(&record).map_err(|e| e.to_string())?;

            if matches!(playlist.playlist_type, PlaylistType::Manual) {
                db.set_playlist_tracks(&playlist.id, &playlist.track_ids, record.updated_at)
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    })() {
        let _ = db.clear_playlists();
        emit_playlist_load_event(
            &app,
            &PlaylistLoadStatus::Corrupt {
                reason: err.clone(),
                attempted_recovery: false,
                recovered_from: None,
            },
        );
        return Err(err);
    }

    emit_playlist_load_event(
        &app,
        &PlaylistLoadStatus::Recovered {
            source: backup_path
                .file_name()
                .map(|value| value.to_string_lossy().to_string())
                .unwrap_or_else(|| "legacy-migration-backup".to_string()),
            message: "Migrated legacy playlists.json to SQLite storage.".to_string(),
        },
    );

    Ok(())
}

#[tauri::command]
pub async fn get_playlists(
    db: tauri::State<'_, SharedDatabase>,
) -> Result<Vec<PlaylistSummary>, String> {
    let db = db.inner().clone();
    tauri::async_runtime::spawn_blocking(move || get_playlists_blocking(db))
        .await
        .map_err(|error| format!("Playlist task failed: {error}"))?
}

fn get_playlists_blocking(db: SharedDatabase) -> Result<Vec<PlaylistSummary>, String> {
    let records = db.get_all_playlists().map_err(|e| e.to_string())?;
    let mut summaries = Vec::with_capacity(records.len());
    let mut all_tracks = None;
    for record in records {
        let detail = build_detail_from_record(&db, &record, &mut all_tracks)?;
        summaries.push(to_summary_from_detail(&detail));
    }
    Ok(summaries)
}

#[tauri::command]
pub async fn get_playlist_detail(
    playlist_id: String,
    db: tauri::State<'_, SharedDatabase>,
) -> Result<PlaylistDetail, String> {
    let db = db.inner().clone();
    tauri::async_runtime::spawn_blocking(move || get_playlist_detail_blocking(playlist_id, db))
        .await
        .map_err(|error| format!("Playlist task failed: {error}"))?
}

fn get_playlist_detail_blocking(
    playlist_id: String,
    db: SharedDatabase,
) -> Result<PlaylistDetail, String> {
    get_playlist_detail_internal(&db, &playlist_id)
}

#[tauri::command]
pub async fn create_playlist(
    guard: tauri::State<'_, SharedPlaylistGuard>,
    db: tauri::State<'_, SharedDatabase>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
    name: String,
    playlist_type: PlaylistType,
    smart_rules: Option<Vec<SmartPlaylistRule>>,
    folder_path: Option<String>,
) -> Result<PlaylistDetail, String> {
    let guard = guard.inner().clone();
    let db = db.inner().clone();
    let roots_state = roots_state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        create_playlist_blocking(
            guard,
            db,
            roots_state,
            name,
            playlist_type,
            smart_rules,
            folder_path,
        )
    })
    .await
    .map_err(|error| format!("Playlist task failed: {error}"))?
}

fn create_playlist_blocking(
    guard: SharedPlaylistGuard,
    db: SharedDatabase,
    roots_state: SharedLibraryRoots,
    name: String,
    playlist_type: PlaylistType,
    smart_rules: Option<Vec<SmartPlaylistRule>>,
    folder_path: Option<String>,
) -> Result<PlaylistDetail, String> {
    let _lock = guard.lock.lock();

    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        return Err("Playlist name is required".to_string());
    }
    validate_smart_rules(smart_rules.as_deref().unwrap_or_default())?;
    if playlist_type == PlaylistType::FolderSync {
        let path = folder_path
            .as_deref()
            .filter(|path| !path.trim().is_empty())
            .ok_or_else(|| "A folder-synced playlist requires a folder path".to_string())?;
        let roots = roots_state.read().roots.clone();
        ensure_existing_path_allowed(Path::new(path), &roots, "create folder playlist")?;
    }

    let now = now_millis_u64()?;
    let db_row = DbPlaylist {
        id: next_playlist_id()?,
        name: trimmed_name.to_string(),
        playlist_type: playlist_type.as_db_value().to_string(),
        folder_path,
        smart_rules: serialize_rules(&smart_rules),
        created_at: to_i64(now),
        updated_at: to_i64(now),
        is_pinned: false,
        pinned_at: None,
        last_synced_at: None,
        sync_error: None,
    };

    db.create_playlist(&db_row).map_err(|e| e.to_string())?;
    get_playlist_detail_internal(&db, &db_row.id)
}

#[tauri::command]
pub async fn update_playlist(
    guard: tauri::State<'_, SharedPlaylistGuard>,
    db: tauri::State<'_, SharedDatabase>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
    request: UpdatePlaylistRequest,
) -> Result<PlaylistDetail, String> {
    let guard = guard.inner().clone();
    let db = db.inner().clone();
    let roots_state = roots_state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        update_playlist_blocking(guard, db, roots_state, request)
    })
    .await
    .map_err(|error| format!("Playlist task failed: {error}"))?
}

fn update_playlist_blocking(
    guard: SharedPlaylistGuard,
    db: SharedDatabase,
    roots_state: SharedLibraryRoots,
    request: UpdatePlaylistRequest,
) -> Result<PlaylistDetail, String> {
    let _lock = guard.lock.lock();
    let UpdatePlaylistRequest {
        playlist_id,
        name,
        playlist_type,
        track_ids,
        smart_rules,
        folder_path,
    } = request;

    let mut playlist = db
        .get_playlist_by_id(&playlist_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Playlist not found".to_string())?;

    if let Some(next_name) = name {
        let trimmed = next_name.trim();
        if trimmed.is_empty() {
            return Err("Playlist name is required".to_string());
        }
        playlist.name = trimmed.to_string();
    }

    if let Some(next_type) = playlist_type {
        playlist.playlist_type = next_type.as_db_value().to_string();
        if next_type != PlaylistType::Smart {
            playlist.smart_rules = None;
        }
        if next_type != PlaylistType::FolderSync {
            playlist.folder_path = None;
        }
    }

    if let Some(next_rules) = smart_rules {
        validate_smart_rules(&next_rules)?;
        playlist.smart_rules = serialize_rules(&Some(next_rules));
    }

    if let Some(next_folder) = folder_path {
        let trimmed = next_folder.trim();
        playlist.folder_path = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
    }

    if PlaylistType::from_db_value(&playlist.playlist_type) == PlaylistType::FolderSync {
        let path = playlist
            .folder_path
            .as_deref()
            .filter(|path| !path.trim().is_empty())
            .ok_or_else(|| "A folder-synced playlist requires a folder path".to_string())?;
        let roots = roots_state.read().roots.clone();
        ensure_existing_path_allowed(Path::new(path), &roots, "update folder playlist")?;
    }

    playlist.updated_at = to_i64(now_millis_u64()?);
    playlist.sync_error = None;
    db.replace_playlist(&playlist).map_err(|e| e.to_string())?;

    if let Some(ids) = track_ids {
        db.set_playlist_tracks(&playlist_id, &ids, playlist.updated_at)
            .map_err(|e| e.to_string())?;
    }

    get_playlist_detail_internal(&db, &playlist_id)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePlaylistRequest {
    playlist_id: String,
    name: Option<String>,
    playlist_type: Option<PlaylistType>,
    track_ids: Option<Vec<String>>,
    smart_rules: Option<Vec<SmartPlaylistRule>>,
    folder_path: Option<String>,
}

#[tauri::command]
pub async fn delete_playlist(
    guard: tauri::State<'_, SharedPlaylistGuard>,
    db: tauri::State<'_, SharedDatabase>,
    playlist_id: String,
) -> Result<(), String> {
    let guard = guard.inner().clone();
    let db = db.inner().clone();
    tauri::async_runtime::spawn_blocking(move || delete_playlist_blocking(guard, db, playlist_id))
        .await
        .map_err(|error| format!("Playlist task failed: {error}"))?
}

fn delete_playlist_blocking(
    guard: SharedPlaylistGuard,
    db: SharedDatabase,
    playlist_id: String,
) -> Result<(), String> {
    let _lock = guard.lock.lock();
    db.delete_playlist(&playlist_id).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn set_playlist_pinned(
    guard: tauri::State<'_, SharedPlaylistGuard>,
    db: tauri::State<'_, SharedDatabase>,
    playlist_id: String,
    is_pinned: bool,
) -> Result<PlaylistDetail, String> {
    let guard = guard.inner().clone();
    let db = db.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        set_playlist_pinned_blocking(guard, db, playlist_id, is_pinned)
    })
    .await
    .map_err(|error| format!("Playlist task failed: {error}"))?
}

fn set_playlist_pinned_blocking(
    guard: SharedPlaylistGuard,
    db: SharedDatabase,
    playlist_id: String,
    is_pinned: bool,
) -> Result<PlaylistDetail, String> {
    let _lock = guard.lock.lock();

    let playlist = db
        .get_playlist_by_id(&playlist_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Playlist not found".to_string())?;

    let now = to_i64(now_millis_u64()?);
    let pinned_at = if is_pinned {
        playlist.pinned_at.or(Some(now))
    } else {
        None
    };

    db.set_playlist_pinned(&playlist_id, is_pinned, pinned_at, now)
        .map_err(|e| e.to_string())?;

    get_playlist_detail_internal(&db, &playlist_id)
}

#[tauri::command]
pub async fn add_tracks_to_playlist(
    guard: tauri::State<'_, SharedPlaylistGuard>,
    db: tauri::State<'_, SharedDatabase>,
    playlist_id: String,
    track_ids: Vec<String>,
    mutation_id: String,
) -> Result<PlaylistDetail, String> {
    let guard = guard.inner().clone();
    let db = db.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        add_tracks_to_playlist_blocking(guard, db, playlist_id, track_ids, mutation_id)
    })
    .await
    .map_err(|error| format!("Playlist task failed: {error}"))?
}

fn add_tracks_to_playlist_blocking(
    guard: SharedPlaylistGuard,
    db: SharedDatabase,
    playlist_id: String,
    track_ids: Vec<String>,
    mutation_id: String,
) -> Result<PlaylistDetail, String> {
    guard.apply_track_mutation(
        &db,
        "add",
        &playlist_id,
        &mutation_id,
        &[&track_ids],
        || {
            let playlist = db
                .get_playlist_by_id(&playlist_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "Playlist not found".to_string())?;

            if PlaylistType::from_db_value(&playlist.playlist_type) != PlaylistType::Manual {
                return Err("Tracks can only be added to manual playlists".to_string());
            }

            db.add_tracks_to_playlist(&playlist_id, &track_ids)
                .map_err(|e| e.to_string())
        },
    )
}

#[tauri::command]
pub async fn remove_tracks_from_playlist(
    guard: tauri::State<'_, SharedPlaylistGuard>,
    db: tauri::State<'_, SharedDatabase>,
    playlist_id: String,
    track_ids: Vec<String>,
    mutation_id: String,
) -> Result<PlaylistDetail, String> {
    let guard = guard.inner().clone();
    let db = db.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        remove_tracks_from_playlist_blocking(guard, db, playlist_id, track_ids, mutation_id)
    })
    .await
    .map_err(|error| format!("Playlist task failed: {error}"))?
}

fn remove_tracks_from_playlist_blocking(
    guard: SharedPlaylistGuard,
    db: SharedDatabase,
    playlist_id: String,
    track_ids: Vec<String>,
    mutation_id: String,
) -> Result<PlaylistDetail, String> {
    guard.apply_track_mutation(
        &db,
        "remove",
        &playlist_id,
        &mutation_id,
        &[&track_ids],
        || {
            db.remove_tracks_from_playlist(&playlist_id, &track_ids)
                .map_err(|e| e.to_string())
        },
    )
}

#[tauri::command]
pub async fn relink_playlist_track(
    guard: tauri::State<'_, SharedPlaylistGuard>,
    db: tauri::State<'_, SharedDatabase>,
    playlist_id: String,
    old_track_id: String,
    new_track_id: String,
) -> Result<PlaylistDetail, String> {
    let guard = guard.inner().clone();
    let db = db.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        relink_playlist_track_blocking(guard, db, playlist_id, old_track_id, new_track_id)
    })
    .await
    .map_err(|error| format!("Playlist task failed: {error}"))?
}

fn relink_playlist_track_blocking(
    guard: SharedPlaylistGuard,
    db: SharedDatabase,
    playlist_id: String,
    old_track_id: String,
    new_track_id: String,
) -> Result<PlaylistDetail, String> {
    let _lock = guard.lock.lock();
    db.relink_playlist_track(
        &playlist_id,
        &old_track_id,
        &new_track_id,
        to_i64(now_millis_u64()?),
    )
    .map_err(|e| e.to_string())?;
    get_playlist_detail_internal(&db, &playlist_id)
}

#[tauri::command]
pub async fn reorder_playlist_tracks(
    guard: tauri::State<'_, SharedPlaylistGuard>,
    db: tauri::State<'_, SharedDatabase>,
    playlist_id: String,
    expected_track_ids: Vec<String>,
    track_ids: Vec<String>,
    mutation_id: String,
) -> Result<PlaylistDetail, String> {
    let guard = guard.inner().clone();
    let db = db.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        reorder_playlist_tracks_blocking(
            guard,
            db,
            playlist_id,
            expected_track_ids,
            track_ids,
            mutation_id,
        )
    })
    .await
    .map_err(|error| format!("Playlist task failed: {error}"))?
}

fn reorder_playlist_tracks_blocking(
    guard: SharedPlaylistGuard,
    db: SharedDatabase,
    playlist_id: String,
    expected_track_ids: Vec<String>,
    track_ids: Vec<String>,
    mutation_id: String,
) -> Result<PlaylistDetail, String> {
    guard.apply_track_mutation(
        &db,
        "reorder",
        &playlist_id,
        &mutation_id,
        &[&expected_track_ids, &track_ids],
        || {
            let playlist = db
                .get_playlist_by_id(&playlist_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "Playlist not found".to_string())?;
            if PlaylistType::from_db_value(&playlist.playlist_type) != PlaylistType::Manual {
                return Err("Only manual playlists can be reordered".to_string());
            }

            let now = to_i64(now_millis_u64()?);
            let reordered = db
                .reorder_playlist_tracks(&playlist_id, &expected_track_ids, &track_ids, now)
                .map_err(|e| e.to_string())?;
            if !reordered {
                return Err("Playlist changed or the requested track order is invalid".to_string());
            }
            Ok(())
        },
    )
}

#[tauri::command]
pub async fn sync_playlist(
    guard: tauri::State<'_, SharedPlaylistGuard>,
    db: tauri::State<'_, SharedDatabase>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
    playlist_id: String,
) -> Result<PlaylistDetail, String> {
    let guard = guard.inner().clone();
    let db = db.inner().clone();
    let roots_state = roots_state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        sync_playlist_blocking(guard, db, roots_state, playlist_id)
    })
    .await
    .map_err(|error| format!("Playlist task failed: {error}"))?
}

fn sync_playlist_blocking(
    guard: SharedPlaylistGuard,
    db: SharedDatabase,
    roots_state: SharedLibraryRoots,
    playlist_id: String,
) -> Result<PlaylistDetail, String> {
    let _lock = guard.lock.lock();

    let playlist = db
        .get_playlist_by_id(&playlist_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Playlist not found".to_string())?;

    let playlist_type = PlaylistType::from_db_value(&playlist.playlist_type);
    let mut sync_error: Option<String> = None;

    if matches!(playlist_type, PlaylistType::FolderSync) {
        match playlist.folder_path.clone() {
            Some(path) if Path::new(&path).is_dir() => {
                let roots = roots_state.read().roots.clone();
                if ensure_existing_path_allowed(Path::new(&path), &roots, "sync folder playlist")
                    .is_err()
                {
                    sync_error = Some(
                        "Folder access is missing. Reauthorize the library source, then sync again."
                            .to_string(),
                    );
                } else {
                    let track_ids = db
                        .get_track_ids_by_folder(&path)
                        .map_err(|e| e.to_string())?;
                    let supported_file_count = WalkDir::new(&path)
                        .follow_links(false)
                        .into_iter()
                        .filter_map(Result::ok)
                        .filter(|entry| {
                            entry.file_type().is_file()
                                && entry.path().extension().is_some_and(|extension| {
                                    crate::library::SUPPORTED_EXTENSIONS
                                        .iter()
                                        .any(|allowed| extension.eq_ignore_ascii_case(allowed))
                                })
                        })
                        .count();
                    db.set_playlist_tracks(&playlist_id, &track_ids, to_i64(now_millis_u64()?))
                        .map_err(|e| e.to_string())?;
                    let not_indexed = supported_file_count.saturating_sub(track_ids.len());
                    if not_indexed > 0 {
                        sync_error = Some(format!(
                            "{not_indexed} supported file(s) are not indexed. Scan this library folder, then sync again."
                        ));
                    }
                }
            }
            Some(_) => {
                sync_error = Some("Folder is not available on disk.".to_string());
            }
            None => {
                sync_error = Some("Folder path is missing.".to_string());
            }
        }
    }

    let now = to_i64(now_millis_u64()?);
    db.set_playlist_sync_state(&playlist_id, Some(now), sync_error.as_deref(), now)
        .map_err(|e| e.to_string())?;

    get_playlist_detail_internal(&db, &playlist_id)
}

#[tauri::command]
pub async fn remove_missing_from_playlist(
    guard: tauri::State<'_, SharedPlaylistGuard>,
    db: tauri::State<'_, SharedDatabase>,
    playlist_id: String,
) -> Result<PlaylistDetail, String> {
    let guard = guard.inner().clone();
    let db = db.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        remove_missing_from_playlist_blocking(guard, db, playlist_id)
    })
    .await
    .map_err(|error| format!("Playlist task failed: {error}"))?
}

fn remove_missing_from_playlist_blocking(
    guard: SharedPlaylistGuard,
    db: SharedDatabase,
    playlist_id: String,
) -> Result<PlaylistDetail, String> {
    let _lock = guard.lock.lock();

    let detail = get_playlist_detail_internal(&db, &playlist_id)?;
    let unavailable_ids = detail
        .entries
        .iter()
        .filter(|entry| !entry.available)
        .map(|entry| entry.track_id.clone())
        .collect::<Vec<_>>();

    if !unavailable_ids.is_empty() {
        db.remove_tracks_from_playlist(&playlist_id, &unavailable_ids)
            .map_err(|e| e.to_string())?;
    }

    get_playlist_detail_internal(&db, &playlist_id)
}

#[tauri::command]
pub async fn reset_playlists_data(
    app: tauri::AppHandle,
    guard: tauri::State<'_, SharedPlaylistGuard>,
    db: tauri::State<'_, SharedDatabase>,
) -> Result<(), String> {
    let guard = guard.inner().clone();
    let db = db.inner().clone();
    tauri::async_runtime::spawn_blocking(move || reset_playlists_data_blocking(app, guard, db))
        .await
        .map_err(|error| format!("Playlist task failed: {error}"))?
}

fn reset_playlists_data_blocking(
    app: tauri::AppHandle,
    guard: SharedPlaylistGuard,
    db: SharedDatabase,
) -> Result<(), String> {
    let _lock = guard.lock.lock();
    db.clear_playlists().map_err(|e| e.to_string())?;
    let _ = app.emit(
        "playlists-recovered",
        PlaylistRecoveredEvent {
            source: "user-reset".to_string(),
            message: "Playlist storage was reset.".to_string(),
        },
    );
    Ok(())
}

#[tauri::command]
pub async fn open_playlists_data_folder(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let folder = app
            .path()
            .app_data_dir()
            .map_err(|error| error.to_string())?;
        fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        tauri_plugin_opener::open_path(folder, None::<&str>).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("Playlist task failed: {error}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_playlists_resolves_smart_and_folder_playlists_from_one_track_load() {
        // Regression for AR-04: get_playlists used to reload the whole tracks table for every
        // smart or folder playlist, synchronously on the main thread.
        let db: SharedDatabase =
            Arc::new(crate::database::Database::in_memory_for_tests().expect("in-memory database"));
        let mut tracks = Vec::new();
        for index in 0..30 {
            let mut track = sample_track(
                &format!("/music/a/{index}.mp3"),
                if index % 2 == 0 { "Even" } else { "Odd" },
                "Album",
                Some(2000),
                120.0,
                index,
                None,
            );
            track.file_path = track.id.clone();
            tracks.push(track);
        }
        db.upsert_tracks_batch(&tracks).expect("seed tracks");
        let rules = |rule: SmartPlaylistRule| serialize_rules(&Some(vec![rule]));
        let playlist =
            |id: &str, kind: PlaylistType, smart: Option<String>, folder: Option<&str>| {
                DbPlaylist {
                    id: id.to_string(),
                    name: id.to_string(),
                    playlist_type: kind.as_db_value().to_string(),
                    folder_path: folder.map(str::to_string),
                    smart_rules: smart,
                    created_at: 1,
                    updated_at: 1,
                    is_pinned: false,
                    pinned_at: None,
                    last_synced_at: None,
                    sync_error: None,
                }
            };
        db.create_playlist(&playlist(
            "even",
            PlaylistType::Smart,
            rules(SmartPlaylistRule::ByArtist {
                artist: "even".to_string(),
            }),
            None,
        ))
        .expect("smart playlist");
        db.create_playlist(&playlist(
            "busy",
            PlaylistType::Smart,
            rules(SmartPlaylistRule::MostPlayed { min_plays: 20 }),
            None,
        ))
        .expect("smart playlist");
        db.create_playlist(&playlist(
            "folder",
            PlaylistType::FolderSync,
            None,
            Some("/music/a"),
        ))
        .expect("folder playlist");

        let summaries = get_playlists_blocking(Arc::clone(&db)).expect("list playlists");
        let count = |id: &str| {
            summaries
                .iter()
                .find(|summary| summary.id == id)
                .map(|summary| summary.track_count)
        };

        assert_eq!(count("even"), Some(15));
        assert_eq!(count("busy"), Some(10));
        assert_eq!(count("folder"), Some(30));
    }

    fn seed_playlist(playlist_type: PlaylistType) -> SharedDatabase {
        let db = Arc::new(crate::database::Database::in_memory_for_tests().expect("test database"));
        db.create_playlist(&DbPlaylist {
            id: "playlist-1".to_string(),
            name: "Playlist".to_string(),
            playlist_type: playlist_type.as_db_value().to_string(),
            folder_path: None,
            smart_rules: None,
            created_at: 1,
            updated_at: 1,
            is_pinned: false,
            pinned_at: None,
            last_synced_at: None,
            sync_error: None,
        })
        .expect("create playlist");
        db
    }

    #[test]
    fn playlist_add_retry_returns_the_original_result_and_checks_its_payload() {
        let guard = create_playlist_guard();
        let db = seed_playlist(PlaylistType::Manual);
        let add = |track: &str, mutation: &str| {
            add_tracks_to_playlist_blocking(
                Arc::clone(&guard),
                Arc::clone(&db),
                "playlist-1".to_string(),
                vec![track.to_string()],
                mutation.to_string(),
            )
        };

        add("a", "mutation-1").expect("add first track");
        db.remove_tracks_from_playlist("playlist-1", &["a".to_string()])
            .expect("remove first track");
        add("b", "mutation-2").expect("add another track");

        assert_eq!(
            add("a", "mutation-1").expect("cached add result").track_ids,
            ["a"]
        );
        assert!(add("c", "mutation-1").is_err());
        assert!(add("c", "").is_err());
        assert!(add("c", &"x".repeat(129)).is_err());
        assert_eq!(
            get_playlist_detail_internal(&db, "playlist-1")
                .expect("current playlist detail")
                .track_ids,
            ["b"]
        );
    }

    #[test]
    fn playlist_remove_retry_does_not_remove_a_track_added_again() {
        let guard = create_playlist_guard();
        let db = seed_playlist(PlaylistType::Manual);
        db.set_playlist_tracks("playlist-1", &["a".into(), "b".into()], 1)
            .expect("seed playlist tracks");
        let remove = || {
            remove_tracks_from_playlist_blocking(
                Arc::clone(&guard),
                Arc::clone(&db),
                "playlist-1".into(),
                vec!["a".into()],
                "remove-a".into(),
            )
        };

        assert_eq!(remove().expect("remove a").track_ids, ["b"]);
        db.add_tracks_to_playlist("playlist-1", &["a".into()])
            .expect("add a again");
        assert_eq!(remove().expect("replay removal result").track_ids, ["b"]);
        assert_eq!(
            get_playlist_detail_internal(&db, "playlist-1")
                .expect("read current playlist")
                .track_ids,
            ["b", "a"]
        );
    }

    #[test]
    fn playlist_reorder_rejects_unknown_missing_and_duplicate_ids() {
        let guard = create_playlist_guard();
        let db = seed_playlist(PlaylistType::Manual);
        db.set_playlist_tracks("playlist-1", &["a".to_string(), "b".to_string()], 1)
            .expect("seed playlist tracks");

        for (index, track_ids) in [vec!["b", "unknown"], vec!["b"], vec!["b", "b"]]
            .into_iter()
            .enumerate()
        {
            assert!(reorder_playlist_tracks_blocking(
                Arc::clone(&guard),
                Arc::clone(&db),
                "playlist-1".to_string(),
                vec!["a".to_string(), "b".to_string()],
                track_ids.into_iter().map(str::to_string).collect(),
                format!("mutation-{index}"),
            )
            .is_err());
        }
        assert_eq!(
            get_playlist_detail_internal(&db, "playlist-1")
                .expect("current playlist detail")
                .track_ids,
            ["a", "b"]
        );
    }

    #[test]
    fn playlist_reorder_rejects_an_outdated_order_with_the_same_members() {
        let guard = create_playlist_guard();
        let db = seed_playlist(PlaylistType::Manual);
        db.set_playlist_tracks("playlist-1", &["a".into(), "b".into(), "c".into()], 1)
            .expect("seed playlist tracks");
        let reorder = |expected: [&str; 3], next: [&str; 3], id: &str| {
            reorder_playlist_tracks_blocking(
                Arc::clone(&guard),
                Arc::clone(&db),
                "playlist-1".into(),
                expected.into_iter().map(str::to_string).collect(),
                next.into_iter().map(str::to_string).collect(),
                id.into(),
            )
        };
        let first =
            reorder(["a", "b", "c"], ["b", "a", "c"], "first").expect("apply first movement");

        assert!(reorder(["a", "b", "c"], ["a", "c", "b"], "stale").is_err());
        let current = get_playlist_detail_internal(&db, "playlist-1")
            .expect("read unchanged playlist detail");
        assert_eq!(
            serde_json::to_value(current).expect("serialize current detail"),
            serde_json::to_value(first).expect("serialize first detail")
        );
    }

    #[test]
    fn playlist_reorder_retry_returns_the_original_detail_without_reapplying() {
        let guard = create_playlist_guard();
        let db = seed_playlist(PlaylistType::Manual);
        db.set_playlist_tracks("playlist-1", &["a".into(), "b".into(), "c".into()], 1)
            .expect("seed playlist tracks");
        let reorder = |expected: [&str; 3], next: [&str; 3], id: &str| {
            reorder_playlist_tracks_blocking(
                Arc::clone(&guard),
                Arc::clone(&db),
                "playlist-1".into(),
                expected.into_iter().map(str::to_string).collect(),
                next.into_iter().map(str::to_string).collect(),
                id.into(),
            )
        };
        let first =
            reorder(["a", "b", "c"], ["b", "a", "c"], "first").expect("apply first movement");
        let second =
            reorder(["b", "a", "c"], ["a", "b", "c"], "second").expect("restore original order");

        let replay =
            reorder(["a", "b", "c"], ["b", "a", "c"], "first").expect("replay first result");
        assert_eq!(
            serde_json::to_value(replay).expect("serialize cached detail"),
            serde_json::to_value(first).expect("serialize first detail")
        );
        let current =
            get_playlist_detail_internal(&db, "playlist-1").expect("read current playlist");
        assert_eq!(
            serde_json::to_value(current).expect("serialize current detail"),
            serde_json::to_value(second).expect("serialize second detail")
        );
    }

    fn sample_track(
        id: &str,
        artist: &str,
        album: &str,
        year: Option<i32>,
        duration: f64,
        play_count: i32,
        rating: Option<i32>,
    ) -> DbTrack {
        DbTrack {
            id: id.to_string(),
            title: id.to_string(),
            artist: artist.to_string(),
            album_artist: None,
            album: album.to_string(),
            genres: Vec::new(),
            year,
            duration,
            file_path: format!("/tmp/{}.mp3", id),
            has_cover_art: false,
            cover_art_hash: None,
            blurhash: None,
            date_added: 100,
            play_count,
            last_played: None,
            rating,
            track_number: None,
            disc_number: None,
            file_format: Some("MP3".to_string()),
            bitrate: None,
            sample_rate: None,
            file_size: None,
        }
    }

    #[test]
    fn smart_rule_filters_by_artist_and_duration() {
        let tracks = vec![
            sample_track("a", "Nassif", "One", Some(2020), 260.0, 10, Some(5)),
            sample_track("b", "Other", "Two", Some(2021), 180.0, 1, Some(2)),
        ];

        let rules = vec![
            SmartPlaylistRule::ByArtist {
                artist: "nass".to_string(),
            },
            SmartPlaylistRule::LongerThan { seconds: 200 },
        ];

        let resolved = resolve_smart_tracks(&tracks, &rules);
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].id, "a");
    }

    #[test]
    fn folder_resolution_matches_prefix() {
        let mut track = sample_track("a", "Artist", "Album", Some(2022), 200.0, 1, None);
        track.file_path = "/Music/Arab/Track.mp3".to_string();

        let mut other = sample_track("b", "Artist", "Album", Some(2022), 200.0, 1, None);
        other.file_path = "/Music/Other/Track.mp3".to_string();

        let resolved = resolve_folder_tracks(&[track, other], "/Music/Arab");
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].id, "a");
    }

    #[cfg(windows)]
    #[test]
    fn folder_resolution_is_case_insensitive_on_windows() {
        let mut track = sample_track("a", "Artist", "Album", Some(2022), 200.0, 1, None);
        track.file_path = "C:/Music/Arab/Track.mp3".to_string();

        let resolved = resolve_folder_tracks(&[track], "c:/music/arab");

        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].id, "a");
    }

    #[test]
    fn smart_playlist_by_genre_matches_each_complete_genre_even_after_sync() {
        let db = Arc::new(crate::database::Database::in_memory_for_tests().expect("test database"));
        let guard = create_playlist_guard();
        let roots = crate::file_ops::create_library_roots_state();
        let track = |id, genres: &[&str]| {
            let mut track = sample_track(id, "Artist", "Album", None, 200.0, 1, None);
            track.genres = genres.iter().map(|genre| genre.to_string()).collect();
            track
        };
        db.upsert_tracks_batch(&[
            track("jazz", &["Classical", "Jazz"]),
            track("fusion", &["Jazz Fusion"]),
            track("untagged", &[]),
        ])
        .expect("store tracks");

        let detail = create_playlist_blocking(
            Arc::clone(&guard),
            Arc::clone(&db),
            Arc::clone(&roots),
            "Jazz".to_string(),
            PlaylistType::Smart,
            Some(vec![SmartPlaylistRule::ByGenre {
                genre: " jAzZ ".to_string(),
            }]),
            None,
        )
        .expect("create genre playlist");
        assert_eq!(detail.track_ids, ["jazz"]);

        let synced =
            sync_playlist_blocking(guard, db, roots, detail.summary.id).expect("sync playlist");
        assert_eq!(synced.track_ids, ["jazz"]);
        assert_eq!(synced.summary.sync_error, None);
    }

    #[test]
    fn genre_rule_validation_rejects_blank_genres() {
        let rules = [SmartPlaylistRule::ByGenre {
            genre: "  ".to_string(),
        }];

        let result = validate_smart_rules(&rules);

        assert_eq!(
            result,
            Err("Genre is required for a By Genre rule.".to_string())
        );
    }

    #[test]
    fn missing_track_entry_is_marked_unavailable() {
        let mut track = sample_track("x", "Artist", "Album", Some(2022), 180.0, 0, None);
        track.file_path = "/__tarab_missing__/track-does-not-exist.mp3".to_string();

        let entry = to_entry(&track, 1);
        assert!(!entry.available);
        assert_eq!(entry.track_id, "x");
        assert_eq!(entry.position, 1);
    }
}
