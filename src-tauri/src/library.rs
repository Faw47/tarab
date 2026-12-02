use parking_lot::Mutex;
use rayon::prelude::*;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::async_runtime::spawn_blocking;
use tauri::{AppHandle, Emitter, Manager};
use walkdir::WalkDir;

use crate::file_ops::{ensure_existing_path_allowed, SharedLibraryRoots};

pub const SUPPORTED_EXTENSIONS: [&str; 10] = [
    "mp3", "flac", "wav", "ogg", "opus", "m4a", "aac", "aiff", "aif", "alac",
];
const MAX_SCAN_DEPTH: usize = 64;
const MAX_SCAN_ENTRIES: usize = 1_000_000;
const MAX_SCAN_AUDIO_BYTES: u64 = 10 * 1024 * 1024 * 1024 * 1024;
const SCAN_PATH_CHUNK_SIZE: usize = 500;
const SCAN_PATH_CHUNK_EVENT: &str = "library-scan-path-chunk";
const RECONCILIATION_LIFETIME: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct LibraryScanPathChunk {
    scan_id: String,
    paths: Vec<String>,
}

/// Most per-entry traversal errors reported for one scan; the rest are counted only.
const MAX_REPORTED_TRAVERSAL_ERRORS: usize = 50;

/// An entry the walk could not read (for example `System Volume Information`). The scan
/// continues, and native reconciliation keeps rows the walk did not see.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScanTraversalError {
    pub(crate) path: Option<String>,
    pub(crate) message: String,
}

#[derive(Debug, Default)]
pub(crate) struct CollectedAudioFiles {
    pub(crate) folder_path: String,
    pub(crate) canonical_folder: PathBuf,
    pub(crate) paths: Vec<String>,
    pub(crate) traversal_errors: Vec<ScanTraversalError>,
    pub(crate) skipped_errors: usize,
}

impl CollectedAudioFiles {
    fn record_error(&mut self, path: Option<&Path>, message: String) {
        if self.traversal_errors.len() < MAX_REPORTED_TRAVERSAL_ERRORS {
            self.traversal_errors.push(ScanTraversalError {
                path: path.map(normalize_library_path),
                message,
            });
        } else {
            self.skipped_errors += 1;
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryScanStreamSummary {
    scan_id: String,
    reconcile_id: Option<String>,
    path_count: usize,
    traversal_errors: Vec<ScanTraversalError>,
    /// Traversal errors beyond the reported ones.
    skipped_error_count: usize,
}

struct ReconcileSession {
    scan_id: String,
    reconcile_id: String,
    cancelled: Arc<AtomicBool>,
    traversal: Option<CollectedAudioFiles>,
    expires_at: Option<Instant>,
}

#[derive(Default)]
pub struct LibraryScanControl {
    import_cancelled: AtomicBool,
    reconciliation: Mutex<Option<ReconcileSession>>,
}

impl LibraryScanControl {
    fn start_reconciliation(&self, scan_id: String) -> Result<(String, Arc<AtomicBool>), String> {
        let mut active = self.reconciliation.lock();
        Self::expire_reconciliation(&mut active);
        if active
            .as_ref()
            .is_some_and(|session| session.scan_id == scan_id)
        {
            return Err("Library scan identifier is already in use".to_string());
        }
        let reconcile_id = format!("{:032x}", rand::random::<u128>());
        let cancelled = Arc::new(AtomicBool::new(false));
        if let Some(previous) = active.replace(ReconcileSession {
            scan_id,
            reconcile_id: reconcile_id.clone(),
            cancelled: cancelled.clone(),
            traversal: None,
            expires_at: None,
        }) {
            previous.cancelled.store(true, Ordering::Relaxed);
        }
        Ok((reconcile_id, cancelled))
    }

    fn complete_reconciliation(
        &self,
        reconcile_id: &str,
        traversal: CollectedAudioFiles,
    ) -> Result<(), String> {
        let mut active = self.reconciliation.lock();
        let session = active
            .as_mut()
            .filter(|session| session.reconcile_id == reconcile_id)
            .ok_or_else(|| "Library scan cancelled".to_string())?;
        session.traversal = Some(traversal);
        session.expires_at = Some(Instant::now() + RECONCILIATION_LIFETIME);
        Ok(())
    }

    fn expire_reconciliation(active: &mut Option<ReconcileSession>) {
        if active
            .as_ref()
            .and_then(|session| session.expires_at)
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            if let Some(session) = active.take() {
                session.cancelled.store(true, Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn take_traversal(
        &self,
        reconcile_id: &str,
    ) -> Result<(CollectedAudioFiles, Arc<AtomicBool>), String> {
        let mut active = self.reconciliation.lock();
        Self::expire_reconciliation(&mut active);
        let session = active
            .as_mut()
            .filter(|session| session.reconcile_id == reconcile_id)
            .ok_or_else(|| {
                "Library scan session is no longer available. Rescan the folder.".to_string()
            })?;
        let traversal = session.traversal.take().ok_or_else(|| {
            "Library scan session has no completed traversal. Rescan the folder.".to_string()
        })?;
        Ok((traversal, session.cancelled.clone()))
    }

    pub(crate) fn commit_reconciliation<T>(
        &self,
        reconcile_id: &str,
        commit: impl FnOnce() -> T,
    ) -> Result<T, String> {
        let mut active = self.reconciliation.lock();
        Self::expire_reconciliation(&mut active);
        if active
            .as_ref()
            .is_none_or(|session| session.reconcile_id != reconcile_id)
        {
            return Err("Library scan cancelled or expired before reconciliation committed".into());
        }
        // Serialize the commit with cancellation and the start of another scan.
        let result = commit();
        active.take();
        Ok(result)
    }

    pub(crate) fn finish_reconciliation(&self, reconcile_id: &str) {
        let mut active = self.reconciliation.lock();
        if active
            .as_ref()
            .is_some_and(|session| session.reconcile_id == reconcile_id)
        {
            active.take();
        }
    }

    fn cancel(&self, scan_id: Option<&str>) {
        match scan_id {
            Some(scan_id) => {
                let mut active = self.reconciliation.lock();
                if active
                    .as_ref()
                    .is_some_and(|session| session.scan_id == scan_id)
                {
                    if let Some(session) = active.take() {
                        session.cancelled.store(true, Ordering::Relaxed);
                    }
                }
            }
            None => self.import_cancelled.store(true, Ordering::Relaxed),
        }
    }
}

pub type SharedLibraryScanControl = Arc<LibraryScanControl>;

pub fn create_library_scan_control() -> SharedLibraryScanControl {
    Arc::new(LibraryScanControl::default())
}

#[cfg(windows)]
fn normalize_library_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[cfg(not(windows))]
fn normalize_library_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub(crate) fn ensure_scan_folder_allowed(
    folder_path: &str,
    roots: &[PathBuf],
) -> Result<PathBuf, String> {
    let path = Path::new(folder_path);

    if !path.exists() {
        return Err(format!("Folder does not exist: {}", folder_path));
    }

    if !path.is_dir() {
        return Err(format!("Path is not a directory: {}", folder_path));
    }

    ensure_existing_path_allowed(path, roots, "scan library folder")
}

fn is_supported_audio_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| SUPPORTED_EXTENSIONS.contains(&ext.to_lowercase().as_str()))
        .unwrap_or(false)
}

fn collect_audio_files(
    folder_path: &str,
    follow_links: bool,
    roots: &[PathBuf],
    force_parallel: bool,
    cancelled: &AtomicBool,
) -> Result<CollectedAudioFiles, String> {
    let canonical_folder = ensure_scan_folder_allowed(folder_path, roots)?;
    let path = Path::new(folder_path);

    let mut entries = Vec::new();
    let mut collected = CollectedAudioFiles {
        folder_path: folder_path.to_owned(),
        ..Default::default()
    };
    let mut visited_entries = 0_usize;
    let mut audio_bytes = 0_u64;
    for entry in WalkDir::new(&canonical_folder)
        .max_depth(MAX_SCAN_DEPTH)
        .follow_links(follow_links)
        .into_iter()
    {
        if cancelled.load(Ordering::Relaxed) {
            return Err("Library scan cancelled before traversal completed".to_string());
        }
        let entry = match entry {
            Ok(entry) => entry,
            // The scan root itself must be readable; anything below it is skipped and reported.
            Err(error) if error.depth() == 0 => {
                return Err(format!("Library traversal is incomplete: {}", error));
            }
            Err(error) => {
                collected.record_error(error.path(), error.to_string());
                continue;
            }
        };
        visited_entries += 1;
        if visited_entries > MAX_SCAN_ENTRIES {
            return Err(format!(
                "Library scan exceeded the {} entry limit",
                MAX_SCAN_ENTRIES
            ));
        }
        if entry.file_type().is_dir() && entry.depth() == MAX_SCAN_DEPTH {
            return Err(format!(
                "Library scan exceeded the {} level depth limit",
                MAX_SCAN_DEPTH
            ));
        }
        if !entry.file_type().is_file() {
            continue;
        }
        if !is_supported_audio_path(entry.path()) {
            continue;
        }
        let bytes = match entry.metadata() {
            Ok(metadata) => metadata.len(),
            Err(error) => {
                collected.record_error(
                    Some(entry.path()),
                    format!("Failed to inspect audio file: {}", error),
                );
                continue;
            }
        };
        audio_bytes = audio_bytes.saturating_add(bytes);
        if audio_bytes > MAX_SCAN_AUDIO_BYTES {
            return Err("Library scan exceeded the total audio byte limit".to_string());
        }
        entries.push(entry);
    }

    let scan_file = |entry: &walkdir::DirEntry| {
        let relative = entry
            .path()
            .strip_prefix(&canonical_folder)
            .map_err(|_| "Could not resolve the path within the scan folder".to_string())?;
        // Keep the spelling used by existing library rows, including followed directory aliases.
        let library_path = path.join(relative);
        if library_path.to_str().is_none() {
            return Err("Audio file path cannot be represented as UTF-8".to_string());
        }
        ensure_existing_path_allowed(entry.path(), roots, "scan library file")?;
        Ok(normalize_library_path(&library_path))
    };

    let files: Vec<_> = if force_parallel || entries.len() >= 1_500 {
        entries.par_iter().map(scan_file).collect()
    } else {
        entries.iter().map(scan_file).collect()
    };
    for (entry, file) in entries.iter().zip(files) {
        match file {
            Ok(path) => collected.paths.push(path),
            Err(error) => collected.record_error(Some(entry.path()), error),
        }
    }
    if cancelled.load(Ordering::Relaxed) {
        return Err("Library scan cancelled before traversal completed".to_string());
    }
    if ensure_scan_folder_allowed(folder_path, roots)? != canonical_folder {
        return Err("Library scan folder changed during traversal".to_string());
    }
    collected.canonical_folder = canonical_folder;
    Ok(collected)
}

fn validate_scan_id(scan_id: &str) -> Result<(), String> {
    if scan_id.is_empty()
        || scan_id.len() > 64
        || !scan_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err("scanId must contain 1 to 64 safe characters".to_string());
    }
    Ok(())
}

fn emit_scan_paths(
    app: &AppHandle,
    scan_id: String,
    reconcile_id: Option<String>,
    collected: &CollectedAudioFiles,
    cancelled: &AtomicBool,
) -> Result<LibraryScanStreamSummary, String> {
    let main = app
        .get_webview_window("main")
        .ok_or_else(|| "Main window is not available for scan results".to_string())?;
    for chunk in collected.paths.chunks(SCAN_PATH_CHUNK_SIZE) {
        if cancelled.load(Ordering::Relaxed) {
            return Err("Library scan cancelled while streaming paths".into());
        }
        main.emit(
            SCAN_PATH_CHUNK_EVENT,
            LibraryScanPathChunk {
                scan_id: scan_id.clone(),
                paths: chunk.to_vec(),
            },
        )
        .map_err(|error| format!("Failed to stream library scan results: {error}"))?;
    }
    Ok(LibraryScanStreamSummary {
        scan_id,
        reconcile_id,
        path_count: collected.paths.len(),
        traversal_errors: collected.traversal_errors.clone(),
        skipped_error_count: collected.skipped_errors,
    })
}

#[tauri::command]
pub async fn scan_library(
    app: AppHandle,
    scan_id: String,
    folder_path: String,
    follow_links: Option<bool>,
    for_reconciliation: Option<bool>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
    scan_control: tauri::State<'_, SharedLibraryScanControl>,
) -> Result<LibraryScanStreamSummary, String> {
    let roots = roots_state.inner().read().roots.clone();
    run_library_scan(
        app,
        scan_id,
        folder_path,
        follow_links.unwrap_or(false),
        false,
        for_reconciliation.unwrap_or(false),
        roots,
        scan_control.inner().clone(),
    )
    .await
}

#[tauri::command]
pub async fn scan_library_parallel(
    app: AppHandle,
    scan_id: String,
    folder_path: String,
    follow_links: Option<bool>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
    scan_control: tauri::State<'_, SharedLibraryScanControl>,
) -> Result<LibraryScanStreamSummary, String> {
    let roots = roots_state.inner().read().roots.clone();
    run_library_scan(
        app,
        scan_id,
        folder_path,
        follow_links.unwrap_or(false),
        true,
        false,
        roots,
        scan_control.inner().clone(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_library_scan(
    app: AppHandle,
    scan_id: String,
    folder_path: String,
    follow_links: bool,
    force_parallel: bool,
    for_reconciliation: bool,
    roots: Vec<PathBuf>,
    scan_control: SharedLibraryScanControl,
) -> Result<LibraryScanStreamSummary, String> {
    validate_scan_id(&scan_id)?;
    let session = if for_reconciliation {
        let folder = Path::new(&folder_path);
        if !folder.is_absolute()
            || folder
                .components()
                .any(|part| part == std::path::Component::ParentDir)
        {
            return Err(
                "Library scan folder must be an absolute path without parent traversal".to_string(),
            );
        }
        Some(scan_control.start_reconciliation(scan_id.clone())?)
    } else {
        scan_control
            .import_cancelled
            .store(false, Ordering::Relaxed);
        None
    };
    let reconcile_id = session.as_ref().map(|(id, _)| id.clone());
    let control = scan_control.clone();
    let result = spawn_blocking(move || {
        let cancelled = match &session {
            Some((_, cancelled)) => cancelled.as_ref(),
            None => &control.import_cancelled,
        };
        let traversal = collect_audio_files(
            &folder_path,
            follow_links,
            &roots,
            force_parallel,
            cancelled,
        )?;
        let summary = emit_scan_paths(
            &app,
            scan_id,
            session.as_ref().map(|(id, _)| id.clone()),
            &traversal,
            cancelled,
        )?;
        if let Some((id, _)) = session {
            control.complete_reconciliation(&id, traversal)?;
        }
        Ok(summary)
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|result| result);
    if result.is_err() {
        if let Some(id) = reconcile_id {
            scan_control.finish_reconciliation(&id);
        }
    }
    result
}

#[tauri::command]
pub fn cancel_library_scan(
    scan_id: Option<String>,
    scan_control: tauri::State<'_, SharedLibraryScanControl>,
) {
    scan_control.cancel(scan_id.as_deref());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("tarab-library-{}-{}", name, nonce));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn scan_rejects_folders_outside_library_roots() {
        let allowed_root = temp_dir("allowed");
        let outside_root = temp_dir("outside");
        let roots = vec![fs::canonicalize(&allowed_root).expect("canonical root")];

        let result = collect_audio_files(
            &outside_root.to_string_lossy(),
            false,
            &roots,
            false,
            &AtomicBool::new(false),
        );

        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .contains("outside configured library roots"));

        let _ = fs::remove_dir_all(allowed_root);
        let _ = fs::remove_dir_all(outside_root);
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_entry_is_reported_and_the_scan_continues() {
        // Regression for QA-08: the first walk error failed the whole scan.
        let root = temp_dir("unreadable");
        fs::write(root.join("a.mp3"), b"not audio").expect("write a");
        fs::create_dir_all(root.join("sub")).expect("create sub");
        fs::write(root.join("sub").join("b.mp3"), b"not audio").expect("write b");
        std::os::unix::fs::symlink(root.join("missing-target"), root.join("broken"))
            .expect("create dangling link");
        let roots = vec![fs::canonicalize(&root).expect("canonical root")];

        let collected = collect_audio_files(
            &root.to_string_lossy(),
            true,
            &roots,
            false,
            &AtomicBool::new(false),
        )
        .expect("scan continues past the unreadable entry");

        assert_eq!(collected.paths.len(), 2);
        assert_eq!(collected.traversal_errors.len(), 1);
        assert!(collected.traversal_errors[0]
            .path
            .as_deref()
            .is_some_and(|path| path.ends_with("broken")));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn scan_stream_ids_reject_event_name_injection() {
        assert!(validate_scan_id("scan-0123_abcd").is_ok());
        assert!(validate_scan_id("").is_err());
        assert!(validate_scan_id("../scan").is_err());
        assert!(validate_scan_id("scan:event").is_err());
        assert!(validate_scan_id(&"a".repeat(65)).is_err());
        assert_eq!(SCAN_PATH_CHUNK_SIZE, 500);
    }

    #[test]
    fn scan_returns_supported_files_inside_library_roots() {
        let allowed_root = temp_dir("allowed");
        let track = allowed_root.join("track.mp3");
        let opus = allowed_root.join("track.OPUS");
        let wma = allowed_root.join("legacy.wma");
        let ignored = allowed_root.join("cover.jpg");
        fs::write(&track, b"not audio").expect("write track");
        fs::write(&opus, b"not audio").expect("write Opus path");
        fs::write(&wma, b"not audio").expect("write WMA path");
        fs::write(&ignored, b"not audio").expect("write ignored");
        let roots = vec![fs::canonicalize(&allowed_root).expect("canonical root")];

        let mut files = collect_audio_files(
            &allowed_root.to_string_lossy(),
            false,
            &roots,
            false,
            &AtomicBool::new(false),
        )
        .expect("scan allowed root")
        .paths;

        files.sort();
        assert_eq!(
            files,
            vec![
                normalize_library_path(&opus),
                normalize_library_path(&track)
            ]
        );
        assert!(wma.exists());

        let _ = fs::remove_dir_all(allowed_root);
    }

    #[test]
    fn cancelled_scan_returns_before_reconciliation_input_is_created() {
        let allowed_root = temp_dir("cancelled");
        fs::write(allowed_root.join("track.mp3"), b"not audio").expect("write track");
        let roots = vec![fs::canonicalize(&allowed_root).expect("canonical root")];
        let cancelled = AtomicBool::new(true);

        let result = collect_audio_files(
            &allowed_root.to_string_lossy(),
            false,
            &roots,
            false,
            &cancelled,
        );

        assert!(result.is_err());
        assert!(result.unwrap_err().contains("cancelled"));
        let _ = fs::remove_dir_all(allowed_root);
    }

    #[test]
    fn completed_reconciliation_is_consumed_once() {
        let control = LibraryScanControl::default();
        let (id, _) = control.start_reconciliation("scan".into()).unwrap();
        control
            .complete_reconciliation(&id, CollectedAudioFiles::default())
            .unwrap();

        assert!(control.take_traversal(&id).is_ok());
        assert!(control.take_traversal(&id).is_err());
        assert_eq!(control.commit_reconciliation(&id, || 1).unwrap(), 1);
        assert!(control.reconciliation.lock().is_none());
    }

    #[test]
    fn cancelled_and_superseded_sessions_cannot_complete_or_commit() {
        let control = LibraryScanControl::default();
        let (old_id, old_cancelled) = control.start_reconciliation("old".into()).unwrap();
        let (id, cancelled) = control.start_reconciliation("current".into()).unwrap();

        assert!(old_cancelled.load(Ordering::Relaxed));
        assert!(control
            .complete_reconciliation(&old_id, CollectedAudioFiles::default())
            .is_err());
        control.cancel(Some("old"));
        assert!(!cancelled.load(Ordering::Relaxed));

        control
            .complete_reconciliation(&id, CollectedAudioFiles::default())
            .unwrap();
        assert!(control.take_traversal(&id).is_ok());
        control.cancel(Some("current"));
        assert!(cancelled.load(Ordering::Relaxed));
        assert!(control
            .commit_reconciliation(&id, || panic!("cancelled transaction committed"))
            .is_err());
    }

    #[test]
    fn expired_reconciliation_releases_its_evidence_without_committing() {
        let control = LibraryScanControl::default();
        let (id, _) = control.start_reconciliation("scan".into()).unwrap();
        control
            .complete_reconciliation(&id, CollectedAudioFiles::default())
            .unwrap();
        control.reconciliation.lock().as_mut().unwrap().expires_at = Some(Instant::now());

        assert!(control.take_traversal(&id).is_err());
        assert!(control.reconciliation.lock().is_none());
    }
}
