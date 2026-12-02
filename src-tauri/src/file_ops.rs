use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Seek, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use tauri::async_runtime::spawn_blocking;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

use crate::audio::SharedAudioManager;
use crate::database::{DbTrack, SharedDatabase};
use crate::tageditor::FileMutationResult;

#[cfg(windows)]
mod windows_fs;
#[cfg(windows)]
use windows_fs::{remove_file as remove_resolved_file, rename_without_replacing};

const LIBRARY_GRANTS_VERSION: u8 = 1;
const LIBRARY_GRANTS_FILE: &str = "library-grants.json";
const MAX_LIBRARY_GRANTS_BYTES: u64 = 1024 * 1024;
const RECOVERABLE_TRASH_DIR: &str = "recoverable-trash";
const TRASH_RECORD_FILE: &str = "record.json";
const MAX_TRASH_RECORD_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrashRecord {
    version: u8,
    token: String,
    original_path: String,
    stored_file_name: String,
    track: Option<DbTrack>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LibraryGrantRecord {
    id: String,
    path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LibraryGrantFile {
    version: u8,
    grants: Vec<LibraryGrantRecord>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryGrantSummary {
    pub id: String,
    pub path: String,
    pub display_name: String,
    pub status: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryCachedSourceHealth {
    pub grant_id: String,
    pub path: String,
    pub indexed_track_count: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryHealthState {
    pub native_grants: Vec<LibraryGrantSummary>,
    pub cached_sources: Vec<LibraryCachedSourceHealth>,
    pub unavailable_sources: Vec<LibraryGrantSummary>,
    pub watcher_state: &'static str,
    pub repair_actions: Vec<&'static str>,
}

#[derive(Clone, Default)]
pub struct LibraryRootsState {
    pub roots: Vec<PathBuf>,
    grants: Vec<LibraryGrantRecord>,
    transient_files: Vec<PathBuf>,
    /// Incremented by every grant change, so a refresh that started before it does not write back
    /// roots computed from the old grants (for example re-allowing a revoked folder).
    grants_version: u64,
}

impl LibraryRootsState {
    pub(crate) fn grant_paths(&self) -> impl Iterator<Item = &str> {
        self.grants.iter().map(|grant| grant.path.as_str())
    }

    fn set_grants(&mut self, grants: Vec<LibraryGrantRecord>, roots: Vec<PathBuf>) {
        self.grants = grants;
        self.roots = roots;
        self.grants_version += 1;
    }
}

/// Grant changes read the grants, persist the new list and then store it. They run on the blocking
/// pool, so they are serialized here; otherwise two at once could undo each other.
static GRANT_MUTATION: parking_lot::Mutex<()> = parking_lot::const_mutex(());

fn grants_snapshot(roots_state: &SharedLibraryRoots) -> (Vec<LibraryGrantRecord>, u64) {
    let state = roots_state.read();
    (state.grants.clone(), state.grants_version)
}

/// Stores roots recomputed from a grants snapshot, unless the grants changed meanwhile.
fn store_roots_if_current(roots_state: &SharedLibraryRoots, version: u64, roots: Vec<PathBuf>) {
    let mut state = roots_state.write();
    if state.grants_version == version {
        state.roots = roots;
    }
}

pub type SharedLibraryRoots = Arc<RwLock<LibraryRootsState>>;

pub fn create_library_roots_state() -> SharedLibraryRoots {
    Arc::new(RwLock::new(LibraryRootsState::default()))
}

fn grants_path(app: &AppHandle) -> Result<PathBuf, String> {
    let app_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("App data directory not available: {}", e))?;
    fs::create_dir_all(&app_dir)
        .map_err(|e| format!("Failed to create app data directory: {}", e))?;
    Ok(app_dir.join(LIBRARY_GRANTS_FILE))
}

fn recoverable_trash_path(app: &AppHandle) -> Result<PathBuf, String> {
    let app_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("App data directory not available: {e}"))?;
    let trash_dir = app_dir.join(RECOVERABLE_TRASH_DIR);
    fs::create_dir_all(&trash_dir)
        .map_err(|e| format!("Failed to create recoverable Trash directory: {e}"))?;
    canonicalize_existing_path(&trash_dir)
}

fn valid_undo_token(token: &str) -> bool {
    token.len() == 32 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn write_trash_record(path: &Path, record: &TrashRecord) -> Result<(), String> {
    let bytes =
        serde_json::to_vec(record).map_err(|e| format!("Failed to encode Trash record: {e}"))?;
    if bytes.len() as u64 > MAX_TRASH_RECORD_BYTES {
        return Err("Trash record exceeds the allowed size".to_string());
    }
    #[cfg(windows)]
    let create = windows_fs::create_record(path);
    #[cfg(not(windows))]
    let create = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path);
    let mut file = create.map_err(|e| format!("Failed to create Trash record: {e}"))?;
    file.write_all(&bytes)
        .map_err(|e| format!("Failed to write Trash record: {e}"))?;
    file.sync_all()
        .map_err(|e| format!("Failed to sync Trash record: {e}"))
}

fn read_trash_record(path: &Path) -> Result<TrashRecord, String> {
    let file = open_resolved_file(path).map_err(|e| format!("Failed to open Trash record: {e}"))?;
    let mut bytes = Vec::new();
    file.take(MAX_TRASH_RECORD_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed to read Trash record: {e}"))?;
    if bytes.len() as u64 > MAX_TRASH_RECORD_BYTES {
        return Err("Trash record is invalid".to_string());
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("Failed to decode Trash record: {e}"))
}

fn discard_trash_entry(entry_dir: &Path) {
    let _ = remove_resolved_file(&entry_dir.join(TRASH_RECORD_FILE));
    #[cfg(windows)]
    let _ = windows_fs::remove_empty_directory(entry_dir);
    #[cfg(not(windows))]
    let _ = fs::remove_dir(entry_dir);
}

fn write_grants_atomic(path: &Path, grant_file: &LibraryGrantFile) -> Result<(), String> {
    let data = serde_json::to_vec_pretty(grant_file)
        .map_err(|e| format!("Failed to serialize library grants: {}", e))?;
    let temp_path = path.with_extension(format!("json.{:032x}.tmp", rand::random::<u128>()));
    let backup_path = path.with_extension("json.bak");

    let mut temp = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(|e| format!("Failed to create temporary library grants file: {}", e))?;
    temp.write_all(&data)
        .map_err(|e| format!("Failed to write library grants: {}", e))?;
    temp.sync_all()
        .map_err(|e| format!("Failed to sync library grants: {}", e))?;
    drop(temp);

    let had_existing = path.exists();
    if had_existing {
        let _ = fs::remove_file(&backup_path);
        fs::rename(path, &backup_path)
            .map_err(|e| format!("Failed to stage existing library grants: {}", e))?;
    }

    if let Err(err) = fs::rename(&temp_path, path) {
        if had_existing {
            let _ = fs::rename(&backup_path, path);
        }
        let _ = fs::remove_file(&temp_path);
        return Err(format!("Failed to replace library grants: {}", err));
    }

    if had_existing {
        let _ = fs::remove_file(&backup_path);
    }
    Ok(())
}

/// Moves a file, also across volumes. `fs::rename` cannot move between file systems (a library on
/// an external drive or NAS mount and the Trash in app data); then the file is copied to a hidden
/// temporary name in the target folder, synced, checked by length, renamed into place, and only
/// then removed from its source.
pub(crate) fn move_path(from: &Path, to: &Path) -> std::io::Result<()> {
    move_path_with(from, to, rename_without_replacing, remove_copied_source)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_without_replacing(from: &Path, to: &Path) -> std::io::Result<()> {
    let (from_parent, from_name) = resolved_parent_and_name(from)?;
    let (to_parent, to_name) = resolved_parent_and_name(to)?;
    rename_noreplace_at(&from_parent, from_name, &to_parent, to_name)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_noreplace_at(
    from_parent: &std::os::fd::OwnedFd,
    from_name: &std::ffi::OsStr,
    to_parent: &std::os::fd::OwnedFd,
    to_name: &std::ffi::OsStr,
) -> io::Result<()> {
    use rustix::fs::{renameat_with, RenameFlags};
    use rustix::io::Errno;
    match renameat_with(
        from_parent,
        from_name,
        to_parent,
        to_name,
        RenameFlags::NOREPLACE,
    ) {
        // NFS and some FUSE drivers reject rename flags. A new link still fails if occupied.
        Err(error)
            if [Errno::INVAL, Errno::NOSYS, Errno::NOTSUP, Errno::OPNOTSUPP].contains(&error) =>
        {
            link_then_remove(from_parent, from_name, to_parent, to_name)
        }
        result => result.map_err(Into::into),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn link_then_remove(
    from_parent: &std::os::fd::OwnedFd,
    from_name: &std::ffi::OsStr,
    to_parent: &std::os::fd::OwnedFd,
    to_name: &std::ffi::OsStr,
) -> io::Result<()> {
    use rustix::fs::{linkat, statat, unlinkat, AtFlags, FileType};
    let flags = AtFlags::SYMLINK_NOFOLLOW;
    let source = statat(from_parent, from_name, flags)?;
    if FileType::from_raw_mode(source.st_mode) != FileType::RegularFile {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a regular file",
        ));
    }
    linkat(from_parent, from_name, to_parent, to_name, AtFlags::empty())?;
    let matches =
        |entry: rustix::fs::Stat| entry.st_ino == source.st_ino && entry.st_dev == source.st_dev;
    if statat(from_parent, from_name, flags).is_ok_and(matches)
        && statat(to_parent, to_name, flags).is_ok_and(matches)
    {
        return unlinkat(from_parent, from_name, AtFlags::empty()).map_err(|error| {
            io::Error::other(format!(
                "The destination was saved but the source could not be removed: {error}"
            ))
        });
    }
    Err(io::Error::other(
        "The source changed during the move. The destination copy was preserved.",
    ))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn resolved_parent_and_name(path: &Path) -> io::Result<(std::os::fd::OwnedFd, &std::ffi::OsStr)> {
    let invalid_path =
        || io::Error::new(io::ErrorKind::InvalidInput, "Expected a resolved file path");
    let name = path.file_name().ok_or_else(invalid_path)?;
    let parent = path.parent().ok_or_else(invalid_path)?;
    Ok((open_resolved_directory(parent, false)?, name))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_resolved_directory(path: &Path, create: bool) -> io::Result<std::os::fd::OwnedFd> {
    use rustix::fs::{open, openat, Mode, OFlags};
    let invalid_path =
        || io::Error::new(io::ErrorKind::InvalidInput, "Expected a resolved file path");
    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir) {
        return Err(invalid_path());
    }
    #[cfg(target_os = "linux")]
    let access = OFlags::PATH;
    #[cfg(target_os = "macos")]
    let access = OFlags::from_bits_retain(libc::O_SEARCH as _);
    let flags = access | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut directory = open("/", flags, Mode::empty())?;
    for part in parts {
        let Component::Normal(part) = part else {
            return Err(invalid_path());
        };
        directory = match openat(&directory, part, flags, Mode::empty()) {
            Err(rustix::io::Errno::NOENT) if create => {
                match rustix::fs::mkdirat(&directory, part, Mode::from_bits_truncate(0o777)) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(error) => return Err(error.into()),
                }
                openat(&directory, part, flags, Mode::empty())?
            }
            result => result?,
        };
    }
    Ok(directory)
}

/// Opens the exact resolved path and returns a regular-file handle for subsequent reads.
pub(crate) fn open_resolved_file(path: &Path) -> io::Result<fs::File> {
    require_regular_file(open_resolved_file_handle(path)?)
}

fn require_regular_file(file: fs::File) -> io::Result<fs::File> {
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a regular file",
        ));
    }
    Ok(file)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_resolved_file_handle(path: &Path) -> io::Result<fs::File> {
    let (parent, name) = resolved_parent_and_name(path)?;
    open_readable_file_at(&parent, name)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_readable_file_at(
    parent: &std::os::fd::OwnedFd,
    name: &std::ffi::OsStr,
) -> io::Result<fs::File> {
    use rustix::fs::{openat, Mode, OFlags};
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    Ok(openat(parent, name, flags, Mode::empty())?.into())
}

#[cfg(windows)]
fn open_resolved_file_handle(path: &Path) -> io::Result<fs::File> {
    let (directory, name) = windows_fs::Directory::for_file(path)?;
    directory.read(name)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn open_resolved_file_handle(path: &Path) -> io::Result<fs::File> {
    fs::File::open(path)
}

struct StagedLocation {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    directory: std::os::fd::OwnedFd,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    name: String,
    #[cfg(windows)]
    directory: windows_fs::Directory,
    #[cfg(windows)]
    staged: fs::File,
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    path: PathBuf,
}

impl StagedLocation {
    fn create(target: &Path) -> io::Result<(Self, fs::File)> {
        let name = format!(".tarab-{:016x}.tmp", rand::random::<u64>());
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use rustix::fs::{openat, Mode, OFlags};
            let (directory, _) = resolved_parent_and_name(target)?;
            let flags = OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
            let file = openat(
                &directory,
                name.as_str(),
                flags,
                Mode::from_bits_truncate(0o666),
            )?;
            Ok((Self { directory, name }, file.into()))
        }
        #[cfg(windows)]
        {
            let (directory, _) = windows_fs::Directory::for_file(target)?;
            let staged = directory.create_staged_file(name.as_ref())?;
            let file = staged.try_clone().inspect_err(|_| {
                let _ = windows_fs::mark_for_removal(&staged);
            })?;
            Ok((Self { directory, staged }, file))
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            let path = target.with_file_name(name);
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)?;
            Ok((Self { path }, file))
        }
    }

    fn open_original(&self, target: &Path) -> io::Result<fs::File> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let name = target
                .file_name()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Target has no name"))?;
            require_regular_file(open_readable_file_at(&self.directory, name)?)
        }
        #[cfg(windows)]
        {
            let name = target
                .file_name()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Target has no name"))?;
            self.directory.read(name)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        open_resolved_file(target)
    }

    fn publish(&self, target: &Path, replace: bool) -> io::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use rustix::fs::{openat, renameat, Mode, OFlags};
            let name = target
                .file_name()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Target has no name"))?;
            if replace {
                renameat(&self.directory, self.name.as_str(), &self.directory, name)?;
            } else {
                rename_noreplace_at(&self.directory, self.name.as_ref(), &self.directory, name)?;
            }
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
            if let Ok(directory) = openat(&self.directory, ".", flags, Mode::empty()) {
                let _ = rustix::fs::fsync(&directory);
            }
            Ok(())
        }
        #[cfg(windows)]
        {
            let name = target
                .file_name()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Target has no name"))?;
            self.directory.rename_from(&self.staged, name, replace)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            if replace {
                fs::rename(&self.path, target)
            } else {
                rename_without_replacing(&self.path, target)
            }
        }
    }

    fn discard(&self) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let _ = rustix::fs::unlinkat(
            &self.directory,
            self.name.as_str(),
            rustix::fs::AtFlags::empty(),
        );
        #[cfg(windows)]
        let _ = windows_fs::mark_for_removal(&self.staged);
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let _ = remove_resolved_file(&self.path);
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn rename_without_replacing(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::hard_link(from, to)?;
    if let Err(error) = fs::remove_file(from) {
        let _ = fs::remove_file(to);
        return Err(error);
    }
    Ok(())
}

fn move_path_with(
    from: &Path,
    to: &Path,
    rename: impl Fn(&Path, &Path) -> std::io::Result<()>,
    remove_source: impl FnOnce(&Path, fs::File) -> io::Result<()>,
) -> std::io::Result<()> {
    match rename(from, to) {
        Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => {}
        result => return result,
    }
    #[cfg(windows)]
    let (mut source, _source_parent) = windows_fs::open_move_source(from)?;
    #[cfg(not(windows))]
    let mut source = open_resolved_file(from)?;
    let original_metadata = source.metadata()?;
    // The copy is written through a handle created writable, so a read-only source (common for
    // ripped music) can still be synced and cleaned up; its permissions are applied at the end.
    let (staged, mut staged_file) = StagedLocation::create(to)?;
    let copied = (|| {
        let length = std::io::copy(&mut source, &mut staged_file)?;
        staged_file.set_permissions(original_metadata.permissions())?;
        staged_file.sync_all()?;
        let current_metadata = source.metadata()?;
        if length != original_metadata.len()
            || length != current_metadata.len()
            || original_metadata.modified().ok() != current_metadata.modified().ok()
        {
            return Err(io::Error::other("The source changed during the copy"));
        }
        drop(staged_file);
        staged.publish(to, false)
    })();
    if let Err(error) = copied {
        staged.discard();
        return Err(error);
    }
    remove_source(from, source).map_err(|error| {
        io::Error::other(format!(
            "The destination was saved but the source could not be removed: {error}"
        ))
    })
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn remove_copied_source(path: &Path, original: fs::File) -> io::Result<()> {
    use rustix::fs::{fstat, statat, unlinkat, AtFlags};
    let expected = fstat(&original)?;
    let (parent, name) = resolved_parent_and_name(path)?;
    let current = statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if current.st_dev != expected.st_dev || current.st_ino != expected.st_ino {
        return Err(io::Error::other("The source file changed"));
    }
    unlinkat(&parent, name, AtFlags::empty()).map_err(Into::into)
}

#[cfg(windows)]
fn remove_copied_source(_path: &Path, original: fs::File) -> io::Result<()> {
    windows_fs::mark_for_removal(&original)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn remove_copied_source(path: &Path, original: fs::File) -> io::Result<()> {
    drop(original);
    remove_resolved_file(path)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn remove_resolved_file(path: &Path) -> io::Result<()> {
    let (parent, file_name) = resolved_parent_and_name(path)?;
    rustix::fs::unlinkat(&parent, file_name, rustix::fs::AtFlags::empty()).map_err(Into::into)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn remove_resolved_file(path: &Path) -> io::Result<()> {
    fs::remove_file(path)
}

/// Replaces `target` without ever leaving it half-written. `write` fills a temporary sibling (a
/// copy of `target` when `copy_original` is set), which is synced and renamed over `target`. A
/// failure at any step leaves `target` unchanged and removes the temporary file.
pub(crate) fn replace_file_atomically(
    target: &Path,
    copy_original: bool,
    write: impl FnOnce(&mut fs::File) -> Result<(), String>,
) -> Result<(), String> {
    if target.file_name().is_none() {
        return Err("File has no name".to_string());
    }
    let (location, mut staged) = StagedLocation::create(target)
        .map_err(|e| format!("Failed to reserve a staging file: {e}"))?;

    let result = (|| {
        let permissions = if copy_original {
            let mut original = location
                .open_original(target)
                .map_err(|e| format!("Failed to open the original file: {e}"))?;
            std::io::copy(&mut original, &mut staged)
                .and_then(|_| staged.rewind())
                .map_err(|e| format!("Failed to stage a copy of the file: {e}"))?;
            Some(
                original
                    .metadata()
                    .map_err(|e| e.to_string())?
                    .permissions(),
            )
        } else {
            None
        };
        write(&mut staged)?;
        if let Some(permissions) = permissions {
            staged
                .set_permissions(permissions)
                .map_err(|e| format!("Failed to preserve the file permissions: {e}"))?;
        }
        staged
            .sync_all()
            .map_err(|e| format!("Failed to sync the updated file: {}", e))?;
        drop(staged);
        location
            .publish(target, true)
            .map_err(|e| format!("Failed to replace the file: {e}"))
    })();

    if result.is_err() {
        location.discard();
    }
    result
}

fn active_roots(grants: &[LibraryGrantRecord]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for grant in grants {
        let path = PathBuf::from(&grant.path);
        let is_symlink = fs::symlink_metadata(&path)
            .map(|metadata| metadata.file_type().is_symlink())
            .unwrap_or(true);
        if path.is_dir() && !is_symlink {
            if let Ok(canonical) = fs::canonicalize(&path) {
                roots.push(canonical);
            }
            roots.push(path);
        }
    }
    normalize_library_roots(roots)
}

fn grant_summary(grant: &LibraryGrantRecord) -> LibraryGrantSummary {
    let path = PathBuf::from(&grant.path);
    let is_symlink = fs::symlink_metadata(&path)
        .map(|metadata| metadata.file_type().is_symlink())
        .unwrap_or(true);
    let available = path.is_dir() && !is_symlink && fs::canonicalize(&path).is_ok();
    let display_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or(&grant.path)
        .to_string();
    LibraryGrantSummary {
        id: grant.id.clone(),
        path: grant.path.clone(),
        display_name,
        status: if available { "available" } else { "missing" },
    }
}

pub fn load_library_roots_state(app: &AppHandle) -> Result<SharedLibraryRoots, String> {
    let path = grants_path(app)?;
    let grants = if path.exists() {
        let metadata = fs::symlink_metadata(&path)
            .map_err(|e| format!("Failed to inspect library grants: {}", e))?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err("Library grants storage is not a regular file".to_string());
        }
        if metadata.len() > MAX_LIBRARY_GRANTS_BYTES {
            return Err("Library grants storage exceeds the size limit".to_string());
        }
        let data = fs::read(&path).map_err(|e| format!("Failed to read library grants: {}", e))?;
        let file: LibraryGrantFile = serde_json::from_slice(&data)
            .map_err(|e| format!("Failed to parse library grants: {}", e))?;
        if file.version != LIBRARY_GRANTS_VERSION {
            return Err(format!(
                "Unsupported library grants version: {}",
                file.version
            ));
        }
        file.grants
    } else {
        Vec::new()
    };
    let roots = active_roots(&grants);
    Ok(Arc::new(RwLock::new(LibraryRootsState {
        roots,
        grants,
        transient_files: Vec::new(),
        grants_version: 0,
    })))
}

fn persist_grants(app: &AppHandle, grants: &[LibraryGrantRecord]) -> Result<(), String> {
    write_grants_atomic(
        &grants_path(app)?,
        &LibraryGrantFile {
            version: LIBRARY_GRANTS_VERSION,
            grants: grants.to_vec(),
        },
    )
}

/// Re-checks every grant folder on disk, so it runs off the main thread.
#[tauri::command]
pub async fn list_library_grants(
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<Vec<LibraryGrantSummary>, String> {
    let roots_state = roots_state.inner().clone();
    spawn_blocking(move || {
        let (grants, version) = grants_snapshot(&roots_state);
        let roots = active_roots(&grants);
        let summaries = grants.iter().map(grant_summary).collect();
        store_roots_if_current(&roots_state, version, roots);
        summaries
    })
    .await
    .map_err(|e| e.to_string())
}

/// Checks grant folders on disk and counts indexed tracks per folder, off the main thread.
#[tauri::command]
pub async fn get_library_health(
    roots_state: tauri::State<'_, SharedLibraryRoots>,
    db: tauri::State<'_, SharedDatabase>,
) -> Result<LibraryHealthState, String> {
    let roots_state = roots_state.inner().clone();
    let db = db.inner().clone();
    spawn_blocking(move || library_health(&roots_state, &db))
        .await
        .map_err(|e| e.to_string())?
}

fn library_health(
    roots_state: &SharedLibraryRoots,
    db: &SharedDatabase,
) -> Result<LibraryHealthState, String> {
    // Disk checks and database counts run without holding the roots lock.
    let (grants, version) = grants_snapshot(roots_state);
    let roots = active_roots(&grants);
    let native_grants = grants.iter().map(grant_summary).collect::<Vec<_>>();
    let cached_sources = grants
        .iter()
        .map(|grant| {
            Ok(LibraryCachedSourceHealth {
                grant_id: grant.id.clone(),
                path: grant.path.clone(),
                indexed_track_count: db
                    .count_tracks_by_folder(&grant.path)
                    .map_err(|e| e.to_string())?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let unavailable_sources = native_grants
        .iter()
        .filter(|grant| grant.status == "missing")
        .cloned()
        .collect::<Vec<_>>();
    let watcher_state = if roots.is_empty() {
        "inactive"
    } else {
        "ready"
    };
    let repair_actions = if native_grants.is_empty() {
        vec!["addFolder"]
    } else if unavailable_sources.is_empty() {
        vec!["addFolder", "rescan"]
    } else {
        vec!["reauthorize", "addFolder", "viewDetails"]
    };
    store_roots_if_current(roots_state, version, roots);
    Ok(LibraryHealthState {
        native_grants,
        cached_sources,
        unavailable_sources,
        watcher_state,
        repair_actions,
    })
}

#[tauri::command]
pub async fn select_library_folder(
    app: AppHandle,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<Option<LibraryGrantSummary>, String> {
    let roots_state = roots_state.inner().clone();
    // The dialog wait, canonicalize and grants write all block, so none of it runs on an async
    // worker.
    spawn_blocking(move || select_library_folder_blocking(&app, &roots_state))
        .await
        .map_err(|e| e.to_string())?
}

fn select_library_folder_blocking(
    app: &AppHandle,
    roots_state: &SharedLibraryRoots,
) -> Result<Option<LibraryGrantSummary>, String> {
    let selected = app
        .dialog()
        .file()
        .set_title("Select Music Folder")
        .blocking_pick_folder();
    let Some(selected) = selected else {
        return Ok(None);
    };
    let selected = selected
        .into_path()
        .map_err(|e| format!("Selected folder path is invalid: {}", e))?;
    if !selected.is_dir() {
        return Err("Selected library path is not a folder".to_string());
    }
    let canonical = fs::canonicalize(&selected)
        .map_err(|e| format!("Failed to resolve selected library folder: {}", e))?;
    grant_library_path(app, roots_state, canonical).map(Some)
}

#[tauri::command]
pub async fn reauthorize_library_grant(
    app: AppHandle,
    grant_id: String,
    db: tauri::State<'_, SharedDatabase>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<Option<LibraryGrantSummary>, String> {
    let db = db.inner().clone();
    let roots_state = roots_state.inner().clone();
    spawn_blocking(move || reauthorize_library_grant_blocking(&app, &grant_id, &db, &roots_state))
        .await
        .map_err(|e| e.to_string())?
}

fn reauthorize_library_grant_blocking(
    app: &AppHandle,
    grant_id: &str,
    db: &SharedDatabase,
    roots_state: &SharedLibraryRoots,
) -> Result<Option<LibraryGrantSummary>, String> {
    let selected = app
        .dialog()
        .file()
        .set_title("Reconnect Music Folder")
        .blocking_pick_folder();
    let Some(selected) = selected else {
        return Ok(None);
    };
    let selected = selected
        .into_path()
        .map_err(|e| format!("Selected folder path is invalid: {}", e))?;
    let canonical = fs::canonicalize(&selected)
        .map_err(|e| format!("Failed to resolve selected library folder: {}", e))?;
    let folder_path = validate_library_grant_folder(&canonical)?;

    #[cfg(windows)]
    let canonical_string = folder_path.replace('\\', "/");
    #[cfg(not(windows))]
    let canonical_string = folder_path.to_owned();

    let _mutation = GRANT_MUTATION.lock();
    let current = roots_state.read().grants.clone();
    let grant = current
        .iter()
        .find(|grant| grant.id == grant_id)
        .cloned()
        .ok_or_else(|| "The library source no longer exists".to_string())?;
    if current.iter().any(|candidate| {
        candidate.id != grant_id
            && (canonical.starts_with(Path::new(&candidate.path))
                || Path::new(&candidate.path).starts_with(&canonical))
    }) {
        return Err("The selected folder overlaps another library source".to_string());
    }

    db.rebase_track_paths(&grant.path, &canonical_string)
        .map_err(|e| format!("Failed to reconnect indexed tracks: {}", e))?;

    let mut next = current;
    if let Some(entry) = next.iter_mut().find(|entry| entry.id == grant_id) {
        entry.path = canonical_string;
    }
    if let Err(error) = persist_grants(app, &next) {
        let _ = db.rebase_track_paths(
            next.iter()
                .find(|entry| entry.id == grant_id)
                .map(|entry| entry.path.as_str())
                .unwrap_or_default(),
            &grant.path,
        );
        return Err(error);
    }

    let updated = next
        .iter()
        .find(|entry| entry.id == grant_id)
        .cloned()
        .ok_or_else(|| "The reconnected library source was lost".to_string())?;
    let roots = active_roots(&next);
    roots_state.write().set_grants(next, roots);
    Ok(Some(grant_summary(&updated)))
}

/// A stored grant path resolved the way new selections are, so overlap checks compare like with
/// like. Stored strings can differ from `fs::canonicalize` output: a path through a symlink, or on
/// Windows the forward-slash form of a verbatim (`\\?\`) path.
fn grant_resolved_path(grant: &LibraryGrantRecord) -> PathBuf {
    let stored = PathBuf::from(&grant.path);
    fs::canonicalize(&stored).unwrap_or(stored)
}

/// Same test as `active_roots`: the stored folder exists and its last component is not a symlink.
/// An inactive grant (shown as missing) must not block or absorb a new selection.
fn grant_is_active(grant: &LibraryGrantRecord) -> bool {
    let path = PathBuf::from(&grant.path);
    let is_symlink = fs::symlink_metadata(&path)
        .map(|metadata| metadata.file_type().is_symlink())
        .unwrap_or(true);
    path.is_dir() && !is_symlink
}

/// The active grant that already covers `canonical` (the same folder or a parent), if any.
fn covering_grant<'a>(
    grants: &'a [LibraryGrantRecord],
    canonical: &Path,
) -> Option<&'a LibraryGrantRecord> {
    grants
        .iter()
        .find(|grant| grant_is_active(grant) && canonical.starts_with(grant_resolved_path(grant)))
}

fn validate_library_grant_folder(canonical: &Path) -> Result<&str, String> {
    if !canonical.is_dir() {
        return Err("Selected library path is not a folder".to_string());
    }
    // A launch intent stores the canonical folder shown during consent. If it now resolves to a
    // different destination, that destination was never approved.
    let resolved = fs::canonicalize(canonical)
        .map_err(|e| format!("Failed to resolve selected library folder: {e}"))?;
    if resolved != canonical {
        return Err("The selected library folder changed. Choose it again.".to_string());
    }
    if canonical.parent().is_none() {
        return Err("Choose a subfolder of the drive.".to_string());
    }
    let home = dirs::home_dir().and_then(|path| fs::canonicalize(path).ok());
    if home.as_deref() == Some(canonical) {
        return Err("Choose a folder inside your home directory.".to_string());
    }
    canonical
        .to_str()
        .ok_or_else(|| "The selected folder path cannot be stored as UTF-8.".to_string())
}

pub(crate) fn grant_library_path(
    app: &AppHandle,
    roots_state: &SharedLibraryRoots,
    canonical: PathBuf,
) -> Result<LibraryGrantSummary, String> {
    let folder_path = validate_library_grant_folder(&canonical)?;
    #[cfg(windows)]
    let canonical_string = folder_path.replace('\\', "/");
    #[cfg(not(windows))]
    let canonical_string = folder_path.to_owned();
    let _mutation = GRANT_MUTATION.lock();
    let current = roots_state.read().grants.clone();
    if let Some(existing) = covering_grant(&current, &canonical) {
        return Ok(grant_summary(existing));
    }

    let mut next = current;
    next.retain(|grant| {
        !(grant_is_active(grant) && grant_resolved_path(grant).starts_with(&canonical))
    });
    let grant = LibraryGrantRecord {
        id: format!("{:032x}", rand::random::<u128>()),
        path: canonical_string,
    };
    next.push(grant.clone());
    next.sort_by(|a, b| a.path.cmp(&b.path));
    persist_grants(app, &next)?;

    let roots = active_roots(&next);
    roots_state.write().set_grants(next, roots);
    Ok(grant_summary(&grant))
}

pub(crate) fn authorize_transient_file(
    roots_state: &SharedLibraryRoots,
    path: &Path,
) -> Result<PathBuf, String> {
    let canonical = canonicalize_existing_path(path)?;
    if canonical != path {
        return Err("The file-open target changed. Open the file again.".to_string());
    }
    if !canonical.is_file() {
        return Err("Launch file is not a regular file".to_string());
    }
    let mut state = roots_state.write();
    if !state.transient_files.contains(&canonical) {
        state.transient_files.push(canonical.clone());
    }
    Ok(canonical)
}

pub(crate) fn ensure_path_allowed_by_state(
    path: &Path,
    state: &LibraryRootsState,
    action: &str,
) -> Result<PathBuf, String> {
    let canonical = canonicalize_existing_path(path)?;
    if state.transient_files.contains(&canonical) {
        return Ok(canonical);
    }
    ensure_path_allowed(&canonical, &state.roots, action)?;
    Ok(canonical)
}

pub(crate) fn submit_authorized_playback<T, E>(
    roots_state: &SharedLibraryRoots,
    path: &Path,
    denied: impl FnOnce(String) -> E,
    submit: impl FnOnce(&Path) -> Result<T, E>,
) -> Result<T, E> {
    // Reserve an exact-file launch grant and submit under one lock, even with concurrent invokes.
    let mut state = roots_state.write();
    let canonical =
        ensure_path_allowed_by_state(path, &state, "play audio file").map_err(denied)?;
    let pending = submit(&canonical)?;
    state
        .transient_files
        .retain(|candidate| candidate != &canonical);
    Ok(pending)
}

#[tauri::command]
pub async fn revoke_library_grant(
    app: AppHandle,
    grant_id: String,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<bool, String> {
    let roots_state = roots_state.inner().clone();
    spawn_blocking(move || revoke_grant(&app, &grant_id, &roots_state))
        .await
        .map_err(|e| e.to_string())?
}

/// Writes the grants file, so it runs off the main thread.
fn revoke_grant(
    app: &AppHandle,
    grant_id: &str,
    roots_state: &SharedLibraryRoots,
) -> Result<bool, String> {
    let _mutation = GRANT_MUTATION.lock();
    let current = roots_state.read().grants.clone();
    let mut next = current.clone();
    next.retain(|grant| grant.id != grant_id);
    if next.len() == current.len() {
        return Ok(false);
    }
    persist_grants(app, &next)?;
    let roots = active_roots(&next);
    roots_state.write().set_grants(next, roots);
    Ok(true)
}

fn normalize_library_roots(mut roots: Vec<PathBuf>) -> Vec<PathBuf> {
    roots.sort_by(|a, b| {
        a.components()
            .count()
            .cmp(&b.components().count())
            .then_with(|| a.cmp(b))
    });
    roots.dedup();

    let mut normalized = Vec::with_capacity(roots.len());
    for root in roots {
        if !is_path_allowed(&root, &normalized) {
            normalized.push(root);
        }
    }
    normalized
}

fn ensure_filename_with_extension(base: &str, source: &Path) -> Result<String, String> {
    if base.trim().is_empty() {
        return Err("Rename target must not be empty".to_string());
    }

    let candidate = if base.contains('.') {
        base.to_string()
    } else if let Some(ext) = source.extension().and_then(|e| e.to_str()) {
        format!("{}.{}", base, ext)
    } else {
        base.to_string()
    };

    let mut components = Path::new(&candidate).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => Ok(candidate),
        _ => Err("Rename target must be a filename, not a path".to_string()),
    }
}

pub(crate) fn canonicalize_existing_path(path: &Path) -> Result<PathBuf, String> {
    fs::canonicalize(path).map_err(|e| format!("Failed to resolve path {}: {}", path.display(), e))
}

pub(crate) fn canonicalize_target_path(path: &Path) -> Result<PathBuf, String> {
    if path.exists() {
        return canonicalize_existing_path(path);
    }

    let mut missing_components: Vec<OsString> = Vec::new();
    let mut cursor = path;

    while !cursor.exists() {
        let file_name = cursor
            .file_name()
            .ok_or_else(|| format!("Target path has no existing parent: {}", path.display()))?;

        if !matches!(
            Path::new(file_name).components().next(),
            Some(Component::Normal(_))
        ) {
            return Err(format!(
                "Target path contains an invalid component: {}",
                path.display()
            ));
        }

        missing_components.push(file_name.to_os_string());
        cursor = cursor
            .parent()
            .ok_or_else(|| format!("Target path has no existing parent: {}", path.display()))?;
    }

    let mut canonical = fs::canonicalize(cursor).map_err(|e| {
        format!(
            "Failed to resolve target ancestor {}: {}",
            cursor.display(),
            e
        )
    })?;

    for component in missing_components.iter().rev() {
        canonical.push(component);
    }

    Ok(canonical)
}

pub(crate) fn is_path_allowed(path: &Path, roots: &[PathBuf]) -> bool {
    roots
        .iter()
        .any(|root| path == root || path.starts_with(root))
}

pub(crate) fn ensure_path_allowed(
    path: &Path,
    roots: &[PathBuf],
    action: &str,
) -> Result<(), String> {
    if roots.is_empty() {
        return Err(
            "File operations are blocked: no library roots configured. Add a library folder first."
                .to_string(),
        );
    }
    if is_path_allowed(path, roots) {
        Ok(())
    } else {
        Err(format!(
            "Blocked {} outside configured library roots: {}",
            action,
            path.display()
        ))
    }
}

pub(crate) fn ensure_existing_path_allowed(
    path: &Path,
    roots: &[PathBuf],
    action: &str,
) -> Result<PathBuf, String> {
    let canonical = canonicalize_existing_path(path)?;
    ensure_path_allowed(&canonical, roots, action)?;
    Ok(canonical)
}

fn ensure_mutation_source_allowed(
    path: &Path,
    roots: &[PathBuf],
    action: &str,
) -> Result<PathBuf, String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|e| format!("Failed to inspect path {}: {}", path.display(), e))?;
    if !metadata.is_file() {
        return Err(format!(
            "Blocked {action}: the source must be a regular file"
        ));
    }
    ensure_existing_path_allowed(path, roots, action)
}

pub(crate) fn ensure_target_path_allowed(
    path: &Path,
    roots: &[PathBuf],
    action: &str,
) -> Result<PathBuf, String> {
    let canonical = canonicalize_target_path(path)?;
    ensure_path_allowed(&canonical, roots, action)?;
    Ok(canonical)
}

#[cfg(test)]
pub(crate) fn collect_deletable_paths(
    file_paths: &[String],
    roots: &[PathBuf],
) -> Result<Vec<(String, PathBuf)>, String> {
    let mut deletable_paths = Vec::new();
    for path in file_paths {
        let p = Path::new(path);
        if p.exists() {
            let canonical = ensure_existing_path_allowed(p, roots, "delete file")?;
            deletable_paths.push((path.clone(), canonical));
        }
    }
    Ok(deletable_paths)
}

fn create_destination_parent_dir(target: &Path) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let result = open_resolved_directory(parent, true).map(drop);
        #[cfg(windows)]
        let result = windows_fs::Directory::open(parent, true).map(drop);
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let result = fs::create_dir_all(parent);
        result.map_err(|e| {
            format!(
                "Failed to create destination directory {}: {}",
                parent.display(),
                e
            )
        })?;
    }
    Ok(())
}

#[tauri::command]
pub async fn rename_file(
    old_path: String,
    new_name: String,
    db: tauri::State<'_, SharedDatabase>,
    audio: tauri::State<'_, SharedAudioManager>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<String, String> {
    let db = db.inner().clone();
    let audio = audio.inner().clone();
    let roots_state = roots_state.inner().clone();
    spawn_blocking(move || {
        let source = PathBuf::from(&old_path);
        if !source.exists() {
            return Err(format!("File does not exist: {}", old_path));
        }
        let roots = roots_state.read().roots.clone();
        let source_canonical =
            ensure_mutation_source_allowed(&source, &roots, "rename source file")?;
        let parent = source_canonical
            .parent()
            .ok_or_else(|| "Source has no parent directory".to_string())?;
        let final_name = ensure_filename_with_extension(&new_name, &source_canonical)?;
        let target = parent.join(final_name);
        if source == target {
            return Ok(target.to_string_lossy().to_string());
        }
        if target.exists() {
            return Err("Target file already exists".into());
        }
        let target = ensure_target_path_allowed(&target, &roots, "rename destination file")?;
        rename_without_replacing(&source_canonical, &target)
            .map_err(|e| format!("Failed to rename: {}", e))?;
        let target_str = target.to_string_lossy().to_string();
        if let Err(err) = db.rename_track_path(&old_path, &target_str) {
            // Try to restore original file path if DB update fails.
            let rollback_result = rename_without_replacing(&target, &source_canonical);
            return match rollback_result {
                Ok(()) => Err(format!(
                    "Failed to update database after rename, operation rolled back: {}",
                    err
                )),
                Err(rollback_err) => Err(format!(
                    "Failed to update database after rename and rollback failed (manual rescan needed). DB error: {}. Rollback error: {}",
                    err, rollback_err
                )),
            };
        }
        let _ = audio.source_renamed(old_path, source_canonical, target);
        Ok(target_str)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn move_file(
    old_path: String,
    new_path: String,
    db: tauri::State<'_, SharedDatabase>,
    audio: tauri::State<'_, SharedAudioManager>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<String, String> {
    let db = db.inner().clone();
    let audio = audio.inner().clone();
    let roots_state = roots_state.inner().clone();
    spawn_blocking(move || {
        let source = PathBuf::from(&old_path);
        if !source.exists() {
            return Err(format!("File does not exist: {}", old_path));
        }
        let roots = roots_state.read().roots.clone();
        let source_canonical = ensure_mutation_source_allowed(&source, &roots, "move source file")?;
        let mut target = PathBuf::from(&new_path);
        if target.is_dir() || new_path.ends_with(std::path::MAIN_SEPARATOR) {
            let file_name = source_canonical
                .file_name()
                .ok_or_else(|| "Could not determine file name".to_string())?;
            target = target.join(file_name);
        }
        if target.exists() {
            return Err("Target file already exists".into());
        }
        let target = ensure_target_path_allowed(&target, &roots, "move destination file")?;
        create_destination_parent_dir(&target)?;
        move_path(&source_canonical, &target).map_err(|e| format!("Failed to move file: {}", e))?;
        let target_str = target.to_string_lossy().to_string();
        if let Err(err) = db.rename_track_path(&old_path, &target_str) {
            // Try to restore original file path if DB update fails.
            let rollback_result = move_path(&target, &source_canonical);
            return match rollback_result {
                Ok(()) => Err(format!(
                    "Failed to update database after move, operation rolled back: {}",
                    err
                )),
                Err(rollback_err) => Err(format!(
                    "Failed to update database after move and rollback failed (manual rescan needed). DB error: {}. Rollback error: {}",
                    err, rollback_err
                )),
            };
        }
        let _ = audio.source_renamed(old_path, source_canonical, target);
        Ok(target_str)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn trash_files(
    app: AppHandle,
    file_paths: Vec<String>,
    db: tauri::State<'_, SharedDatabase>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<Vec<FileMutationResult>, String> {
    let db = db.inner().clone();
    let roots_state = roots_state.inner().clone();
    let trash_root = recoverable_trash_path(&app)?;
    spawn_blocking(move || {
        let roots = roots_state.read().roots.clone();
        let mut seen = std::collections::HashSet::new();
        let mut planned = Vec::with_capacity(file_paths.len());
        for original_path in &file_paths {
            let source = PathBuf::from(original_path);
            let validation = if !seen.insert(original_path.clone()) {
                Err("The request contains the same file more than once".to_string())
            } else if !source.exists() {
                Err("File does not exist".to_string())
            } else if !source.is_file() {
                Err("Target is not a regular file".to_string())
            } else {
                ensure_mutation_source_allowed(&source, &roots, "move file to Trash")
            };
            planned.push((original_path.clone(), validation));
        }

        let mut results = Vec::with_capacity(planned.len());
        for (original_path, validation) in planned {
            let canonical_path = match validation {
                Ok(path) => path,
                Err(error) => {
                    results.push(FileMutationResult {
                        path: original_path,
                        status: "failed".to_string(),
                        operation: "trash".to_string(),
                        error_code: Some("preflightFailed".to_string()),
                        recoverable: true,
                        error_message: Some(error),
                        undo_token: None,
                    });
                    continue;
                }
            };
            let token = format!("{:032x}", rand::random::<u128>());
            let entry_dir = trash_root.join(&token);
            let stored_file_name = canonical_path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("audio-file")
                .to_string();
            let stored_path = entry_dir.join(&stored_file_name);
            #[cfg(windows)]
            let create = windows_fs::create_directory(&entry_dir);
            #[cfg(not(windows))]
            let create = fs::create_dir(&entry_dir);
            if let Err(error) = create {
                results.push(FileMutationResult {
                    path: original_path,
                    status: "failed".to_string(),
                    operation: "trash".to_string(),
                    error_code: Some("trashStorageFailed".to_string()),
                    recoverable: true,
                    error_message: Some(error.to_string()),
                    undo_token: None,
                });
                continue;
            }
            let track = db
                .get_tracks_by_ids(std::slice::from_ref(&original_path))
                .ok()
                .and_then(|mut tracks| tracks.pop());
            let record = TrashRecord {
                version: 1,
                token: token.clone(),
                original_path: original_path.clone(),
                stored_file_name,
                track,
            };
            if let Err(error) = write_trash_record(&entry_dir.join(TRASH_RECORD_FILE), &record) {
                discard_trash_entry(&entry_dir);
                results.push(FileMutationResult {
                    path: original_path,
                    status: "failed".to_string(),
                    operation: "trash".to_string(),
                    error_code: Some("trashStorageFailed".to_string()),
                    recoverable: true,
                    error_message: Some(error),
                    undo_token: None,
                });
                continue;
            }
            if let Err(error) = move_path(&canonical_path, &stored_path) {
                let has_recovery_copy = stored_path.is_file();
                if !has_recovery_copy {
                    discard_trash_entry(&entry_dir);
                }
                results.push(FileMutationResult {
                    path: original_path,
                    status: "failed".to_string(),
                    operation: "trash".to_string(),
                    error_code: Some("fileTrashFailed".to_string()),
                    recoverable: true,
                    error_message: Some(error.to_string()),
                    undo_token: has_recovery_copy.then_some(token),
                });
                continue;
            }
            if let Err(error) = db.delete_tracks(std::slice::from_ref(&original_path)) {
                let rollback = move_path(&stored_path, &canonical_path);
                if rollback.is_ok() {
                    discard_trash_entry(&entry_dir);
                }
                results.push(FileMutationResult {
                    path: original_path,
                    status: "failed".to_string(),
                    operation: "trash".to_string(),
                    error_code: Some("databaseSyncFailed".to_string()),
                    recoverable: rollback.is_ok(),
                    error_message: Some(format!(
                        "Tarab could not update the library after moving the file to Trash: {error}"
                    )),
                    undo_token: rollback.is_err().then_some(token),
                });
                continue;
            }
            results.push(FileMutationResult {
                path: original_path,
                status: "success".to_string(),
                operation: "trash".to_string(),
                error_code: None,
                recoverable: true,
                error_message: None,
                undo_token: Some(token),
            });
        }
        Ok(results)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// A file in Tarab's recoverable Trash, for the Removed files list in Settings.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrashedFileSummary {
    pub token: String,
    pub original_path: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub size_bytes: u64,
    /// When the file was moved to Trash (the entry folder's modification time).
    pub trashed_at_ms: Option<u64>,
}

fn list_trash_entries(trash_root: &Path) -> Vec<TrashedFileSummary> {
    let Ok(entries) = fs::read_dir(trash_root) else {
        return Vec::new();
    };
    let mut items: Vec<TrashedFileSummary> = entries
        .flatten()
        .filter_map(|entry| {
            let token = entry.file_name().to_str()?.to_string();
            if !valid_undo_token(&token) || !entry.path().is_dir() {
                return None;
            }
            let record = read_trash_record(&entry.path().join(TRASH_RECORD_FILE)).ok()?;
            let plain_name = matches!(
                Path::new(&record.stored_file_name)
                    .components()
                    .collect::<Vec<_>>()
                    .as_slice(),
                [std::path::Component::Normal(_)]
            );
            if record.version != 1 || record.token != token || !plain_name {
                return None;
            }
            let size_bytes = fs::metadata(entry.path().join(&record.stored_file_name))
                .map(|metadata| metadata.len())
                .unwrap_or(0);
            let trashed_at_ms = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|elapsed| elapsed.as_millis() as u64);
            Some(TrashedFileSummary {
                token,
                title: record.track.as_ref().map(|track| track.title.clone()),
                artist: record.track.as_ref().map(|track| track.artist.clone()),
                original_path: record.original_path,
                size_bytes,
                trashed_at_ms,
            })
        })
        .collect();
    items.sort_by(|a, b| b.trashed_at_ms.cmp(&a.trashed_at_ms));
    items
}

fn purge_trash_entries(trash_root: &Path, tokens: Vec<String>) -> Vec<FileMutationResult> {
    tokens
        .into_iter()
        .map(|token| {
            let entry_dir = trash_root.join(&token);
            let outcome = (|| {
                if !valid_undo_token(&token) {
                    return Err("The Trash item is invalid".to_string());
                }
                #[cfg(windows)]
                let _parent = windows_fs::Directory::for_file(&entry_dir)
                    .map_err(|e| format!("Failed to open the Trash folder: {e}"))?;
                let record = read_trash_record(&entry_dir.join(TRASH_RECORD_FILE))?;
                if record.token != token {
                    return Err("The Trash item is invalid".to_string());
                }
                fs::remove_dir_all(&entry_dir)
                    .map_err(|e| format!("Failed to delete the Trash item: {e}"))?;
                Ok(record.original_path)
            })();
            match outcome {
                Ok(original_path) => FileMutationResult {
                    path: original_path,
                    status: "success".to_string(),
                    operation: "purge".to_string(),
                    error_code: None,
                    recoverable: false,
                    error_message: None,
                    undo_token: None,
                },
                Err(error) => FileMutationResult {
                    path: String::new(),
                    status: "failed".to_string(),
                    operation: "purge".to_string(),
                    error_code: Some("purgeFailed".to_string()),
                    recoverable: true,
                    error_message: Some(error),
                    undo_token: Some(token),
                },
            }
        })
        .collect()
}

/// Lists files in Tarab's recoverable Trash, newest first.
#[tauri::command]
pub async fn list_trashed_files(app: AppHandle) -> Result<Vec<TrashedFileSummary>, String> {
    let trash_root = recoverable_trash_path(&app)?;
    spawn_blocking(move || list_trash_entries(&trash_root))
        .await
        .map_err(|e| e.to_string())
}

/// Permanently deletes files from Tarab's recoverable Trash.
#[tauri::command]
pub async fn purge_trashed_files(
    app: AppHandle,
    undo_tokens: Vec<String>,
) -> Result<Vec<FileMutationResult>, String> {
    let trash_root = recoverable_trash_path(&app)?;
    spawn_blocking(move || purge_trash_entries(&trash_root, undo_tokens))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn restore_trashed_files(
    app: AppHandle,
    undo_tokens: Vec<String>,
    db: tauri::State<'_, SharedDatabase>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<Vec<FileMutationResult>, String> {
    let db = db.inner().clone();
    let roots_state = roots_state.inner().clone();
    let trash_root = recoverable_trash_path(&app)?;
    spawn_blocking(move || {
        let roots = roots_state.read().roots.clone();
        let mut results = Vec::with_capacity(undo_tokens.len());
        for token in undo_tokens {
            if !valid_undo_token(&token) {
                results.push(FileMutationResult {
                    path: String::new(),
                    status: "failed".to_string(),
                    operation: "restore".to_string(),
                    error_code: Some("invalidUndoToken".to_string()),
                    recoverable: false,
                    error_message: Some("The undo token is invalid".to_string()),
                    undo_token: None,
                });
                continue;
            }
            let entry_dir = trash_root.join(&token);
            let record = match read_trash_record(&entry_dir.join(TRASH_RECORD_FILE)) {
                Ok(record) if record.version == 1 && record.token == token => record,
                Ok(_) => {
                    results.push(FileMutationResult {
                        path: String::new(),
                        status: "failed".to_string(),
                        operation: "restore".to_string(),
                        error_code: Some("invalidUndoToken".to_string()),
                        recoverable: false,
                        error_message: Some("The Trash record does not match the undo token".to_string()),
                        undo_token: None,
                    });
                    continue;
                }
                Err(error) => {
                    results.push(FileMutationResult {
                        path: String::new(),
                        status: "failed".to_string(),
                        operation: "restore".to_string(),
                        error_code: Some("trashRecordMissing".to_string()),
                        recoverable: false,
                        error_message: Some(error),
                        undo_token: None,
                    });
                    continue;
                }
            };
            let original_path = PathBuf::from(&record.original_path);
            let stored_name_is_safe = matches!(
                Path::new(&record.stored_file_name)
                    .components()
                    .collect::<Vec<_>>()
                    .as_slice(),
                [Component::Normal(_)]
            );
            if !stored_name_is_safe {
                results.push(FileMutationResult {
                    path: record.original_path,
                    status: "failed".to_string(),
                    operation: "restore".to_string(),
                    error_code: Some("invalidTrashRecord".to_string()),
                    recoverable: false,
                    error_message: Some("The Trash record contains an invalid file name".to_string()),
                    undo_token: None,
                });
                continue;
            }
            let stored_path = entry_dir.join(&record.stored_file_name);
            let destination = if original_path.exists() {
                Err("A file already exists at the original path".to_string())
            } else if !stored_path.is_file() {
                Err("The recoverable Trash file is missing".to_string())
            } else {
                ensure_target_path_allowed(&original_path, &roots, "restore file from Trash")
            };
            let target = match destination {
                Ok(target) => target,
                Err(error) => {
                results.push(FileMutationResult {
                    path: record.original_path,
                    status: "failed".to_string(),
                    operation: "restore".to_string(),
                    error_code: Some("restorePreflightFailed".to_string()),
                    recoverable: true,
                    error_message: Some(error),
                    undo_token: Some(token),
                });
                continue;
                }
            };
            if let Err(error) = create_destination_parent_dir(&target)
                .and_then(|()| move_path(&stored_path, &target).map_err(|error| error.to_string()))
            {
                results.push(FileMutationResult {
                    path: record.original_path,
                    status: "failed".to_string(),
                    operation: "restore".to_string(),
                    error_code: Some("fileRestoreFailed".to_string()),
                    recoverable: true,
                    error_message: Some(error),
                    undo_token: Some(token),
                });
                continue;
            }
            if let Some(track) = &record.track {
                if let Err(error) = db.upsert_tracks_batch(std::slice::from_ref(track)) {
                    let rollback = move_path(&target, &stored_path);
                    results.push(FileMutationResult {
                        path: record.original_path,
                        status: "failed".to_string(),
                        operation: "restore".to_string(),
                        error_code: Some("databaseSyncFailed".to_string()),
                        recoverable: rollback.is_ok(),
                        error_message: Some(format!(
                            "Tarab restored the file but could not restore its library record: {error}"
                        )),
                        undo_token: rollback.is_ok().then_some(token),
                    });
                    continue;
                }
            }
            discard_trash_entry(&entry_dir);
            results.push(FileMutationResult {
                path: record.original_path,
                status: "success".to_string(),
                operation: "restore".to_string(),
                error_code: None,
                recoverable: false,
                error_message: None,
                undo_token: None,
            });
        }
        Ok(results)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn delete_files(
    file_paths: Vec<String>,
    db: tauri::State<'_, SharedDatabase>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<Vec<FileMutationResult>, String> {
    let db = db.inner().clone();
    let roots_state = roots_state.inner().clone();
    spawn_blocking(move || {
        let roots = roots_state.read().roots.clone();
        let mut seen = std::collections::HashSet::new();
        let mut planned = Vec::with_capacity(file_paths.len());
        for original_path in &file_paths {
            let source = PathBuf::from(original_path);
            let validation = if !seen.insert(original_path.clone()) {
                Err("The request contains the same file more than once".to_string())
            } else if !source.exists() {
                Err("File does not exist".to_string())
            } else if !source.is_file() {
                Err("Target is not a regular file".to_string())
            } else {
                ensure_mutation_source_allowed(&source, &roots, "delete file")
            };
            planned.push((original_path.clone(), validation));
        }

        let mut results = Vec::with_capacity(planned.len());
        for (original_path, validation) in planned {
            let canonical_path = match validation {
                Ok(path) => path,
                Err(error) => {
                    results.push(FileMutationResult {
                        path: original_path,
                        status: "failed".to_string(),
                        operation: "delete".to_string(),
                        error_code: Some("preflightFailed".to_string()),
                        recoverable: true,
                        error_message: Some(error),
                        undo_token: None,
                    });
                    continue;
                }
            };

            let deleted = remove_resolved_file(&canonical_path);
            if let Err(error) = deleted {
                results.push(FileMutationResult {
                    path: original_path,
                    status: "failed".to_string(),
                    operation: "delete".to_string(),
                    error_code: Some("fileDeleteFailed".to_string()),
                    recoverable: true,
                    error_message: Some(error.to_string()),
                    undo_token: None,
                });
                continue;
            }

            match db.delete_tracks(std::slice::from_ref(&original_path)) {
                Ok(_) => results.push(FileMutationResult {
                    path: original_path,
                    status: "success".to_string(),
                    operation: "delete".to_string(),
                    error_code: None,
                    recoverable: false,
                    error_message: None,
                    undo_token: None,
                }),
                Err(error) => results.push(FileMutationResult {
                    path: original_path,
                    status: "failed".to_string(),
                    operation: "delete".to_string(),
                    error_code: Some("databaseSyncFailed".to_string()),
                    recoverable: false,
                    error_message: Some(format!(
                        "The file was deleted, but the database update failed. Rescan the library. {error}"
                    )),
                    undo_token: None,
                }),
            }
        }
        Ok(results)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("tarab-file-ops-{}-{}", name, nonce));
        fs::create_dir_all(&dir).expect("create temp dir");
        fs::canonicalize(dir).expect("resolved fixture directory")
    }

    fn directory_entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_refresh_does_not_overwrite_roots_after_a_grant_change() {
        // Review regression for LD-05: a slow health refresh wrote back roots from grants it read
        // before a revoke, re-allowing the revoked folder.
        let state: SharedLibraryRoots = Arc::new(RwLock::new(LibraryRootsState::default()));
        let (_, version) = grants_snapshot(&state);
        state.write().set_grants(Vec::new(), Vec::new());

        store_roots_if_current(&state, version, vec![PathBuf::from("/revoked")]);
        assert!(state.read().roots.is_empty());

        let (_, current) = grants_snapshot(&state);
        store_roots_if_current(&state, current, vec![PathBuf::from("/music")]);
        assert_eq!(state.read().roots, vec![PathBuf::from("/music")]);
    }

    #[test]
    fn library_grant_folder_rejects_the_filesystem_root() {
        let canonical = fs::canonicalize(std::env::temp_dir()).expect("canonical temp directory");
        let root = canonical.ancestors().last().expect("filesystem root");
        assert!(validate_library_grant_folder(root).is_err());
    }

    #[test]
    fn library_grant_folder_rejects_the_bare_home_directory() {
        let home = dirs::home_dir().expect("home directory");
        let canonical = fs::canonicalize(home).expect("canonical home directory");
        assert!(validate_library_grant_folder(&canonical).is_err());
    }

    #[test]
    fn library_grant_folder_accepts_a_music_directory() {
        let directory = temp_dir("grant-folder");
        let canonical = fs::canonicalize(&directory).expect("canonical music directory");
        let result = validate_library_grant_folder(&canonical);
        let _ = fs::remove_dir_all(directory);
        assert!(result.is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn library_grant_folder_rejects_a_name_that_cannot_be_stored_losslessly() {
        use std::os::unix::ffi::OsStringExt;

        let directory = temp_dir("grant-folder-encoding");
        let folder = directory.join(std::ffi::OsString::from_vec(vec![b'm', 0xff]));
        fs::create_dir(&folder).expect("create a directory with a non-UTF-8 name");
        let canonical = fs::canonicalize(folder).expect("canonical music directory");

        let result = validate_library_grant_folder(&canonical);

        fs::remove_dir_all(directory).expect("remove test directory");
        assert!(result.unwrap_err().contains("UTF-8"));
    }

    #[test]
    fn previously_stored_root_grants_still_activate() {
        let canonical = fs::canonicalize(std::env::temp_dir()).expect("canonical temp directory");
        let root = canonical.ancestors().last().expect("filesystem root");
        let grant = LibraryGrantRecord {
            id: "existing-root".to_string(),
            path: root.to_string_lossy().into_owned(),
        };
        assert!(active_roots(&[grant]).iter().any(|path| path == root));
    }

    #[test]
    fn trashed_files_can_be_listed_and_purged() {
        // Regression for QA-01: Trash contents could not be listed or removed after the undo
        // dialog closed.
        let root = temp_dir("trash-list");
        let token = "a".repeat(32);
        let entry = root.join(&token);
        fs::create_dir_all(&entry).expect("create entry");
        fs::write(entry.join("song.flac"), b"12345").expect("write file");
        write_trash_record(
            &entry.join(TRASH_RECORD_FILE),
            &TrashRecord {
                version: 1,
                token: token.clone(),
                original_path: "/music/song.flac".to_string(),
                stored_file_name: "song.flac".to_string(),
                track: None,
            },
        )
        .expect("write record");
        fs::create_dir_all(root.join("not-a-token")).expect("create stray dir");

        let listed = list_trash_entries(&root);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].original_path, "/music/song.flac");
        assert_eq!(listed[0].size_bytes, 5);

        let results = purge_trash_entries(&root, vec![token.clone(), "../escape".to_string()]);
        assert_eq!(results[0].status, "success");
        assert_eq!(results[1].status, "failed");
        assert!(!entry.exists());
        assert!(root.join("not-a-token").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn moves_preserve_an_existing_destination() {
        let dir = temp_dir("occupied-destination");
        let source = dir.join("source.flac");
        let target = dir.join("target.flac");

        for cross_device in [false, true] {
            fs::write(&source, b"source audio").unwrap();
            fs::write(&target, b"existing audio").unwrap();
            let result = if cross_device {
                move_path_with(
                    &source,
                    &target,
                    |_, _| Err(io::ErrorKind::CrossesDevices.into()),
                    remove_copied_source,
                )
            } else {
                move_path(&source, &target)
            };
            assert_eq!(
                result.unwrap_err().kind(),
                std::io::ErrorKind::AlreadyExists
            );
            assert_eq!(fs::read(&source).unwrap(), b"source audio");
            assert_eq!(fs::read(&target).unwrap(), b"existing audio");
            assert_eq!(directory_entries(&dir), ["source.flac", "target.flac"]);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    #[ignore = "requires a writable network test directory"]
    fn network_drive_moves_never_replace_existing_files() {
        let root = std::env::var_os("TARAB_NETWORK_TEST_ROOT")
            .expect("select an existing writable directory on the network drive");
        let temp = fs::canonicalize(root).unwrap().join(format!(
            ".tarab-network-test-{:032x}",
            rand::random::<u128>()
        ));
        fs::create_dir(&temp).unwrap();
        let source = temp.join("source.flac");
        let occupied = temp.join("existing.flac");
        let new = temp.join("new.flac");
        let local = temp_dir("network-copy");
        let local_source = fs::canonicalize(&local).unwrap().join("local.flac");
        let copied = temp.join("copied.flac");
        let result = (|| -> io::Result<_> {
            fs::write(&source, b"source")?;
            fs::write(&occupied, b"keep")?;
            let rejected_collision = move_path(&source, &occupied).is_err();
            let original = fs::read(&occupied)?;
            move_path(&source, &new)?;
            fs::write(&local_source, b"local source")?;
            let rejected_copy_collision = move_path(&local_source, &occupied).is_err();
            let original_after_copy = fs::read(&occupied)?;
            move_path(&local_source, &copied)?;
            Ok((
                rejected_collision,
                original,
                fs::read(&new)?,
                !source.exists(),
                rejected_copy_collision,
                original_after_copy,
                fs::read(&copied)?,
                !local_source.exists(),
            ))
        })();
        fs::remove_dir_all(&temp).unwrap();
        fs::remove_dir_all(&local).unwrap();
        let (
            rejected_collision,
            original,
            moved,
            source_removed,
            rejected_copy_collision,
            original_after_copy,
            copied,
            local_source_removed,
        ) = result.unwrap();
        assert!(rejected_collision);
        assert_eq!(original, b"keep");
        assert_eq!(moved, b"source");
        assert!(source_removed);
        assert!(rejected_copy_collision);
        assert_eq!(original_after_copy, b"keep");
        assert_eq!(copied, b"local source");
        assert!(local_source_removed);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn hard_link_fallback_moves_only_to_an_empty_destination() {
        use std::ffi::OsStr;

        let dir = temp_dir("hard-link-move");
        let source = dir.join("source.flac");
        let target = dir.join("target.flac");
        let parent = open_resolved_directory(&dir, false).unwrap();
        let move_file = || {
            link_then_remove(
                &parent,
                OsStr::new("source.flac"),
                &parent,
                OsStr::new("target.flac"),
            )
        };
        fs::write(&source, b"source audio").unwrap();
        fs::write(&target, b"existing audio").unwrap();
        assert_eq!(
            move_file().unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&source).unwrap(), b"source audio");
        assert_eq!(fs::read(&target).unwrap(), b"existing audio");

        fs::remove_file(&target).unwrap();
        move_file().unwrap();
        assert!(!source.exists());
        assert_eq!(fs::read(&target).unwrap(), b"source audio");
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn opens_files_through_search_only_directories() {
        use std::io::Read;
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_dir("search-only");
        let file = dir.join("song.flac");
        fs::write(&file, b"audio bytes").unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o111)).unwrap();
        let result = open_resolved_file(&file).and_then(|mut file| {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            Ok(bytes)
        });
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(result.unwrap(), b"audio bytes");
    }

    #[test]
    fn a_move_across_volumes_copies_then_removes_the_source() {
        // Regression for QA-02: Trash and Move used fs::rename, which fails across volumes.
        let dir = temp_dir("cross-device-move");
        fs::create_dir_all(dir.join("trash")).expect("create trash dir");
        let source = dir.join("song.flac");
        let target = dir.join("trash").join("song.flac");
        fs::write(&source, b"audio bytes").expect("write source");

        let cross_device = |_: &Path, _: &Path| -> std::io::Result<()> {
            Err(std::io::Error::from(std::io::ErrorKind::CrossesDevices))
        };
        move_path_with(&source, &target, cross_device, remove_copied_source).expect("move");

        assert!(!source.exists());
        assert_eq!(fs::read(&target).expect("read target"), b"audio bytes");
        let leftovers = fs::read_dir(dir.join("trash")).expect("list").count();
        assert_eq!(leftovers, 1, "no staged copy is left behind");

        // Review regression for QA-02: a read-only source could not be synced or cleaned up.
        let read_only = dir.join("ripped.flac");
        fs::write(&read_only, b"ripped").expect("write read-only source");
        let mut permissions = fs::metadata(&read_only).expect("metadata").permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&read_only, permissions).expect("set read-only");
        let moved = dir.join("trash").join("ripped.flac");
        move_path_with(&read_only, &moved, cross_device, remove_copied_source)
            .expect("move read-only file");
        assert!(!read_only.exists());
        assert_eq!(fs::read(&moved).expect("read moved"), b"ripped");
        assert!(fs::metadata(&moved)
            .expect("moved metadata")
            .permissions()
            .readonly());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_cross_volume_move_retains_the_copy_when_source_cleanup_fails() {
        let dir = temp_dir("cross-device-cleanup");
        let source = dir.join("source.flac");
        let target = dir.join("destination.flac");
        fs::write(&source, b"audio bytes").unwrap();

        let error = move_path_with(
            &source,
            &target,
            |_, _| Err(io::ErrorKind::CrossesDevices.into()),
            |_, _| Err(io::ErrorKind::PermissionDenied.into()),
        )
        .unwrap_err();
        assert!(error.to_string().contains("The destination was saved"));
        assert_eq!(fs::read(&source).unwrap(), b"audio bytes");
        assert_eq!(fs::read(&target).unwrap(), b"audio bytes");
        assert_eq!(directory_entries(&dir), ["destination.flac", "source.flac"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_write_leaves_the_original_file_intact() {
        // Regression for QA-09: tags were written in place, so an interrupted write corrupted
        // the audio file.
        let dir = temp_dir("atomic-fail");
        let track = dir.join("song.flac");
        fs::write(&track, b"original audio").expect("write track");

        let result = replace_file_atomically(&track, true, |staged| {
            staged.write_all(b"half-wri").expect("partial write");
            Err("disk full".to_string())
        });

        assert_eq!(result, Err("disk full".to_string()));
        assert_eq!(fs::read(&track).expect("read track"), b"original audio");
        assert_eq!(directory_entries(&dir), vec!["song.flac".to_string()]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_successful_write_replaces_the_file_from_a_staged_copy() {
        let dir = temp_dir("atomic-ok");
        let track = dir.join("song.flac");
        fs::write(&track, b"original audio").expect("write track");

        replace_file_atomically(&track, true, |staged| {
            use std::io::Read;
            let mut bytes = Vec::new();
            staged.read_to_end(&mut bytes).expect("staged copy");
            assert_eq!(bytes, b"original audio");
            staged
                .rewind()
                .and_then(|_| staged.set_len(0))
                .and_then(|_| staged.write_all(b"tagged audio"))
                .map_err(|e| e.to_string())
        })
        .expect("replace");

        assert_eq!(fs::read(&track).expect("read track"), b"tagged audio");
        assert_eq!(directory_entries(&dir), vec!["song.flac".to_string()]);
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_grant_stored_through_a_symlinked_parent_still_covers_its_subfolders() {
        // Regression for QA-06: the overlap check compared the canonical selection with the raw
        // stored string, so equivalent spellings created duplicate, overlapping grants.
        let dir = temp_dir("grant-overlap");
        fs::create_dir_all(dir.join("real").join("Music").join("Album")).expect("create folders");
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).expect("create link");
        let grants = vec![LibraryGrantRecord {
            id: "grant-1".to_string(),
            path: dir
                .join("link")
                .join("Music")
                .to_string_lossy()
                .into_owned(),
        }];
        let selection =
            fs::canonicalize(dir.join("real").join("Music").join("Album")).expect("selection");

        assert_eq!(
            covering_grant(&grants, &selection).map(|grant| grant.id.as_str()),
            Some("grant-1")
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn an_inactive_symlink_grant_does_not_block_its_real_folder() {
        let dir = temp_dir("grant-inactive");
        fs::create_dir_all(dir.join("real")).expect("create folder");
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).expect("create link");
        let grants = vec![LibraryGrantRecord {
            id: "grant-1".to_string(),
            path: dir.join("link").to_string_lossy().into_owned(),
        }];
        let selection = fs::canonicalize(dir.join("real")).expect("selection");

        assert!(covering_grant(&grants, &selection).is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn grant_file_is_written_with_version_and_records() {
        let temp = temp_dir("grant-file");
        let path = temp.join(LIBRARY_GRANTS_FILE);
        let grant = LibraryGrantRecord {
            id: "grant-1".to_string(),
            path: temp.to_string_lossy().to_string(),
        };

        write_grants_atomic(
            &path,
            &LibraryGrantFile {
                version: LIBRARY_GRANTS_VERSION,
                grants: vec![grant],
            },
        )
        .expect("write grant file");

        let stored: LibraryGrantFile =
            serde_json::from_slice(&fs::read(&path).expect("read grant file"))
                .expect("parse grant file");
        assert_eq!(stored.version, LIBRARY_GRANTS_VERSION);
        assert_eq!(stored.grants.len(), 1);
        assert_eq!(stored.grants[0].id, "grant-1");
        assert!(!path.with_extension("json.tmp").exists());
        assert!(!path.with_extension("json.bak").exists());

        let _ = fs::remove_dir_all(temp);
    }

    #[test]
    fn trash_record_round_trip_preserves_restore_identity() {
        let temp = temp_dir("trash-record");
        let path = temp.join(TRASH_RECORD_FILE);
        let record = TrashRecord {
            version: 1,
            token: "0123456789abcdef0123456789abcdef".to_string(),
            original_path: "/Music/Album/Track.flac".to_string(),
            stored_file_name: "Track.flac".to_string(),
            track: None,
        };

        write_trash_record(&path, &record).expect("write Trash record");
        let loaded = read_trash_record(&path).expect("read Trash record");

        assert_eq!(loaded.token, record.token);
        assert_eq!(loaded.original_path, record.original_path);
        assert_eq!(loaded.stored_file_name, record.stored_file_name);
        assert!(valid_undo_token(&loaded.token));
        assert!(!valid_undo_token("../restore"));

        let _ = fs::remove_dir_all(temp);
    }

    #[test]
    fn trash_record_reader_rejects_oversized_records() {
        let temp = temp_dir("trash-record-limit");
        let path = temp.join(TRASH_RECORD_FILE);
        fs::write(&path, vec![b'x'; MAX_TRASH_RECORD_BYTES as usize + 1])
            .expect("write oversized record");

        assert!(read_trash_record(&path).is_err());

        let _ = fs::remove_dir_all(temp);
    }

    #[cfg(unix)]
    #[test]
    fn active_roots_rejects_a_grant_replaced_by_symlink() {
        use std::os::unix::fs::symlink;

        let container = temp_dir("grant-symlink");
        let granted = container.join("Music");
        let outside = temp_dir("grant-outside");
        fs::create_dir_all(&granted).expect("create granted folder");
        let stored_path = fs::canonicalize(&granted).expect("canonical grant");
        fs::remove_dir(&granted).expect("remove granted folder");
        symlink(&outside, &granted).expect("replace grant with symlink");
        let grant = LibraryGrantRecord {
            id: "grant-1".to_string(),
            path: stored_path.to_string_lossy().to_string(),
        };

        assert!(active_roots(std::slice::from_ref(&grant)).is_empty());
        assert_eq!(grant_summary(&grant).status, "missing");

        let _ = fs::remove_dir_all(container);
        let _ = fs::remove_dir_all(outside);
    }

    #[test]
    fn transient_authority_allows_only_the_exact_file_and_can_be_consumed() {
        let root = temp_dir("transient");
        let allowed = root.join("allowed.mp3");
        let sibling = root.join("sibling.mp3");
        fs::write(&allowed, b"audio").expect("write allowed");
        fs::write(&sibling, b"audio").expect("write sibling");
        let state = create_library_roots_state();

        let approved = fs::canonicalize(&allowed).expect("canonical launch file");
        authorize_transient_file(&state, &approved).expect("authorize exact file");
        assert!(ensure_path_allowed_by_state(&allowed, &state.read(), "test").is_ok());
        assert!(ensure_path_allowed_by_state(&sibling, &state.read(), "test").is_err());

        assert!(
            submit_authorized_playback(&state, &allowed, std::convert::identity, |_| Err::<(), _>(
                "Offline".into()
            ))
            .is_err()
        );
        let resolved =
            submit_authorized_playback(&state, &allowed, std::convert::identity, |path| {
                Ok(path.to_path_buf())
            })
            .unwrap();
        assert_eq!(resolved, approved);
        assert!(ensure_path_allowed_by_state(&allowed, &state.read(), "test").is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rename_filename_validation_rejects_paths() {
        let source = PathBuf::from("song.mp3");

        assert_eq!(
            ensure_filename_with_extension("renamed", &source).expect("plain filename"),
            "renamed.mp3"
        );
        assert!(ensure_filename_with_extension("nested/song", &source).is_err());
        assert!(ensure_filename_with_extension("../escape", &source).is_err());
        assert!(ensure_filename_with_extension("", &source).is_err());
    }

    #[test]
    fn delete_prevalidation_rejects_mixed_outside_root_before_delete() {
        let allowed_root = temp_dir("allowed");
        let outside_root = temp_dir("outside");
        let allowed_file = allowed_root.join("track.mp3");
        let outside_file = outside_root.join("escape.mp3");
        fs::write(&allowed_file, b"allowed").expect("write allowed");
        fs::write(&outside_file, b"outside").expect("write outside");

        let roots = vec![fs::canonicalize(&allowed_root).expect("canonical root")];
        let paths = vec![
            allowed_file.to_string_lossy().to_string(),
            outside_file.to_string_lossy().to_string(),
        ];

        let result = collect_deletable_paths(&paths, &roots);

        assert!(result.is_err());
        assert!(allowed_file.exists());
        assert!(outside_file.exists());

        let _ = fs::remove_dir_all(allowed_root);
        let _ = fs::remove_dir_all(outside_root);
    }

    #[test]
    fn delete_prevalidation_collects_multiple_allowed_files() {
        let allowed_root = temp_dir("multi");
        let first = allowed_root.join("a.mp3");
        let second = allowed_root.join("b.flac");
        fs::write(&first, b"a").expect("write first");
        fs::write(&second, b"b").expect("write second");

        let roots = vec![fs::canonicalize(&allowed_root).expect("canonical root")];
        let paths = vec![
            first.to_string_lossy().to_string(),
            second.to_string_lossy().to_string(),
        ];

        let result = collect_deletable_paths(&paths, &roots).expect("collect allowed");
        assert_eq!(result.len(), 2);

        let _ = fs::remove_dir_all(allowed_root);
    }

    #[cfg(unix)]
    #[test]
    fn mutation_preflight_rejects_symbolic_link_sources() {
        use std::os::unix::fs::symlink;

        let root = temp_dir("mutation-symlink");
        let target = root.join("target.mp3");
        let link = root.join("link.mp3");
        fs::write(&target, b"audio").expect("write target");
        symlink(&target, &link).expect("create symlink");
        let roots = vec![fs::canonicalize(&root).expect("canonical root")];

        assert!(ensure_mutation_source_allowed(&link, &roots, "mutate file").is_err());
        assert!(target.exists());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn library_roots_drop_duplicates_and_nested_children() {
        let temp = temp_dir("roots");
        let music = temp.join("Music");
        let jazz = music.join("Jazz");
        let other = temp.join("Other");
        fs::create_dir_all(&jazz).expect("create nested music");
        fs::create_dir_all(&other).expect("create other root");

        let music = fs::canonicalize(&music).expect("canonical music");
        let jazz = fs::canonicalize(&jazz).expect("canonical jazz");
        let other = fs::canonicalize(&other).expect("canonical other");

        let normalized = normalize_library_roots(vec![
            jazz.clone(),
            other.clone(),
            music.clone(),
            music.clone(),
        ]);

        assert!(normalized.contains(&music));
        assert!(normalized.contains(&other));
        assert!(!normalized.contains(&jazz));
        assert_eq!(normalized.len(), 2);

        let _ = fs::remove_dir_all(temp);
    }

    #[test]
    fn target_validation_allows_new_subdirectories_inside_root() {
        let allowed_root = temp_dir("new-subdir");
        let roots = vec![fs::canonicalize(&allowed_root).expect("canonical root")];
        let target = allowed_root.join("nested").join("album").join("song.mp3");

        let canonical = ensure_target_path_allowed(&target, &roots, "move destination file")
            .expect("target under library root");

        assert_eq!(
            canonical,
            fs::canonicalize(&allowed_root)
                .expect("canonical root")
                .join("nested")
                .join("album")
                .join("song.mp3")
        );

        let _ = fs::remove_dir_all(allowed_root);
    }

    #[test]
    fn target_validation_rejects_parent_dir_traversal() {
        let allowed_root = temp_dir("traversal-allowed");
        let outside_root = temp_dir("traversal-outside");
        let roots = vec![fs::canonicalize(&allowed_root).expect("canonical root")];
        let target = allowed_root
            .join("nested")
            .join("..")
            .join("..")
            .join(outside_root.file_name().expect("outside name"))
            .join("song.mp3");

        let result = ensure_target_path_allowed(&target, &roots, "move destination file");

        assert!(result.is_err());

        let _ = fs::remove_dir_all(allowed_root);
        let _ = fs::remove_dir_all(outside_root);
    }

    #[test]
    fn destination_parent_creation_reports_directory_error() {
        let allowed_root = temp_dir("parent-error");
        let file_parent = allowed_root.join("not-a-dir");
        fs::write(&file_parent, b"file").expect("write file parent");
        let target = file_parent.join("song.mp3");

        let result = create_destination_parent_dir(&target);

        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .contains("Failed to create destination directory"));

        let _ = fs::remove_dir_all(allowed_root);
    }

    #[test]
    fn track_reveal_uses_the_validated_file_in_a_granted_folder() {
        let root = temp_dir("reveal-track");
        let granted = root.join("music");
        let albums = granted.join("albums");
        fs::create_dir_all(&albums).expect("create library folder");
        let track = granted.join("song.mp3");
        fs::write(&track, b"track").expect("create library track");
        let other = root.join("other.mp3");
        fs::write(&other, b"track").expect("create track outside the library");
        let roots = [fs::canonicalize(&granted).expect("resolve library folder")];

        assert_eq!(
            resolve_track_reveal_path(&albums.join("..").join("song.mp3"), &roots).unwrap(),
            fs::canonicalize(&track).expect("resolve library track")
        );
        assert!(resolve_track_reveal_path(&other, &roots).is_err());
        assert!(resolve_track_reveal_path(&granted, &roots).is_err());

        let _ = fs::remove_dir_all(root);
    }
}

fn resolve_track_reveal_path(path: &Path, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let canonical = ensure_existing_path_allowed(path, roots, "reveal file path")?;
    if !canonical.is_file() {
        return Err("Reveal requires a file in a library folder".to_string());
    }
    Ok(canonical)
}

#[tauri::command]
pub async fn reveal_in_file_manager(
    path: String,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<(), String> {
    let roots_state = roots_state.inner().clone();
    spawn_blocking(move || {
        let roots = roots_state.read().roots.clone();
        let canonical = resolve_track_reveal_path(Path::new(&path), &roots)?;
        #[cfg(target_os = "linux")]
        let result = tauri_plugin_opener::open_path(
            canonical
                .parent()
                .ok_or_else(|| "No parent directory".to_string())?,
            None::<&str>,
        );
        #[cfg(not(target_os = "linux"))]
        let result = tauri_plugin_opener::reveal_item_in_dir(canonical);

        result.map_err(|error| format!("Failed to reveal: {error}"))
    })
    .await
    .map_err(|e| e.to_string())?
}
