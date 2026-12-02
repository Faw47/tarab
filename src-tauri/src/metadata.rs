use base64::{engine::general_purpose::STANDARD, Engine};
use lofty::file::{FileType, TaggedFile, TaggedFileExt};
use lofty::picture::Picture;
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::Tag;
use rayon::{prelude::*, ThreadPool, ThreadPoolBuilder};
use serde::Serialize;
use std::collections::HashSet;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use tauri::async_runtime::spawn_blocking;

use crate::database::SharedDatabase;
use crate::file_ops::{
    ensure_existing_path_allowed, ensure_path_allowed_by_state, open_resolved_file,
    SharedLibraryRoots,
};
use crate::image_cache::{
    decode_untrusted_image, is_valid_thumbnail_size, ImageCache, SharedImageCache,
};

#[derive(Debug, Serialize, Clone)]
pub struct TrackMetadata {
    pub title: String,
    pub artist: String,
    pub album_artist: Option<String>,
    pub album: String,
    pub genres: Vec<String>,
    pub year: Option<i32>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub duration_secs: f64,
    pub file_path: String,
    pub has_cover_art: bool,
    pub cover_art_hash: Option<String>,
    pub blurhash: Option<String>,
    pub file_format: String,
    pub bitrate: Option<u32>,
    pub sample_rate: Option<u32>,
    pub file_size: Option<u64>,
}

#[derive(Debug, Serialize, Clone)]
pub struct TrackMetadataWithArt {
    pub title: String,
    pub artist: String,
    pub album_artist: Option<String>,
    pub album: String,
    pub genres: Vec<String>,
    pub year: Option<i32>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub duration_secs: f64,
    pub file_path: String,
    pub cover_art: Option<String>,
    pub blurhash: Option<String>,
    pub file_format: String,
    pub bitrate: Option<u32>,
    pub sample_rate: Option<u32>,
    pub file_size: Option<u64>,
}

#[derive(Debug, Serialize, Clone)]
pub struct CoverArtPalette {
    pub primary: String,
    pub secondary: String,
}

#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CoverArtResolution {
    pub status: String,
    pub hash: Option<String>,
    pub size: String,
    pub cache_available: bool,
    pub regenerated: bool,
    pub failure_reason: Option<String>,
}

const MAX_METADATA_THREADS: usize = 4;

#[cfg(windows)]
fn normalize_path(path: &str) -> String {
    path.replace('\\', "/")
}

#[cfg(not(windows))]
fn normalize_path(path: &str) -> String {
    path.to_string()
}
const MAX_ART_THREADS: usize = 2;
type CoverArtHashResult = (String, Option<(String, Option<String>)>);

fn capped_threads(limit: usize) -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get().min(limit).max(1))
        .unwrap_or(limit.max(1))
}

fn build_pool(limit: usize, name_prefix: &'static str) -> Option<ThreadPool> {
    ThreadPoolBuilder::new()
        .num_threads(capped_threads(limit))
        .thread_name(move |idx| format!("{}-{}", name_prefix, idx))
        .build()
        .ok()
        .or_else(|| ThreadPoolBuilder::new().num_threads(1).build().ok())
}

fn metadata_pool() -> Option<&'static ThreadPool> {
    static POOL: OnceLock<Option<ThreadPool>> = OnceLock::new();
    POOL.get_or_init(|| build_pool(MAX_METADATA_THREADS, "tarab-metadata"))
        .as_ref()
}

fn art_pool() -> Option<&'static ThreadPool> {
    static POOL: OnceLock<Option<ThreadPool>> = OnceLock::new();
    POOL.get_or_init(|| build_pool(MAX_ART_THREADS, "tarab-art"))
        .as_ref()
}

fn run_with_pool<T: Send>(pool: Option<&ThreadPool>, job: impl FnOnce() -> T + Send) -> T {
    if let Some(pool) = pool {
        pool.install(job)
    } else {
        job()
    }
}

/// Estimated duration from the file's audio properties (for example the bitrate of an MP3 with no
/// frame count). Used by playback when the decoder cannot report the length.
pub fn probe_duration_secs(file_path: &Path) -> Option<f64> {
    crate::parse_guard::guard(&file_path.to_string_lossy(), || {
        probe_duration_secs_unguarded(file_path)
    })
    .ok()
    .flatten()
}

fn probe_duration_secs_unguarded(file_path: &Path) -> Option<f64> {
    let options = lofty::config::ParseOptions::new()
        .read_tags(false)
        .read_cover_art(false);
    let file = open_resolved_file(file_path).ok()?;
    let tagged_file = Probe::new(file)
        .guess_file_type()
        .ok()?
        .options(options)
        .read()
        .ok()?;
    let secs = tagged_file.properties().duration().as_secs_f64();
    (secs.is_finite() && secs > 0.0).then_some(secs)
}

// Fast metadata extraction - no cover art loading
fn first_picture(file: &TaggedFile) -> Option<&Picture> {
    // Prefer primary tag pictures, else any picture from any tag
    if let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) {
        if let Some(pic) = tag.pictures().first() {
            return Some(pic);
        }
    }
    file.tags().iter().flat_map(|t| t.pictures().iter()).next()
}

pub(crate) fn read_audio_tags(file: &mut File, path: &Path) -> lofty::error::Result<TaggedFile> {
    let reader = BufReader::new(file);
    let probe = match FileType::from_path(path) {
        Some(file_type) => Probe::with_file_type(reader, file_type),
        None => Probe::new(reader),
    };
    probe.guess_file_type()?.read()
}

pub(crate) fn read_resolved_audio_tags(path: &Path) -> Result<TaggedFile, String> {
    let mut file =
        open_resolved_file(path).map_err(|error| format!("Failed to open file: {error}"))?;
    read_audio_tags(&mut file, path).map_err(|error| format!("Failed to read file: {error}"))
}

pub(crate) fn read_genres(tag: &Tag) -> Vec<String> {
    let mut seen = HashSet::new();
    tag.get_strings(&ItemKey::Genre)
        .flat_map(|value| value.split([';', '\0']))
        .map(str::trim)
        .filter(|genre| !genre.is_empty() && seen.insert(genre.to_lowercase()))
        .map(str::to_owned)
        .collect()
}

fn extract_metadata_fast(file_path: &str, resolved: &Path) -> Option<TrackMetadata> {
    crate::parse_guard::guard(file_path, || {
        extract_metadata_fast_unguarded(file_path, resolved)
    })
    .map_err(|error| eprintln!("{}", error))
    .ok()
    .flatten()
}

fn extract_metadata_fast_unguarded(file_path: &str, resolved: &Path) -> Option<TrackMetadata> {
    let path = Path::new(file_path);

    let mut file = open_resolved_file(resolved).ok()?;
    let tagged_file = read_audio_tags(&mut file, resolved).ok()?;

    let properties = tagged_file.properties();
    let duration_secs = properties.duration().as_secs_f64();
    let bitrate = properties.audio_bitrate();
    let sample_rate = properties.sample_rate();

    let tag = tagged_file
        .primary_tag()
        .or_else(|| tagged_file.first_tag());

    let (title, artist, album_artist, album, year, track_number, disc_number) =
        if let Some(tag) = tag {
            let title = tag.title().map(|s| s.to_string()).unwrap_or_else(|| {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Unknown")
                    .to_string()
            });

            let artist = tag
                .artist()
                .map(|s| s.to_string())
                .unwrap_or_else(|| "Unknown Artist".to_string());
            let album_artist = tag
                .get_string(&lofty::tag::ItemKey::AlbumArtist)
                .map(|s| s.to_string())
                .filter(|s| !s.trim().is_empty());

            let album = tag
                .album()
                .map(|s| s.to_string())
                .unwrap_or_else(|| "Unknown Album".to_string());

            let year = tag.year().map(|y| y as i32);

            (
                title,
                artist,
                album_artist,
                album,
                year,
                tag.track(),
                tag.disk(),
            )
        } else {
            let title = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Unknown")
                .to_string();

            (
                title,
                "Unknown Artist".to_string(),
                None,
                "Unknown Album".to_string(),
                None,
                None,
                None,
            )
        };
    let picture = first_picture(&tagged_file);
    let has_cover_art = picture.is_some();
    let blurhash = picture.and_then(|pic| generate_blurhash_from_bytes(pic.data()));

    let file_format = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_uppercase())
        .unwrap_or_else(|| "UNKNOWN".to_string());
    let file_size = file.metadata().ok().map(|m| m.len());

    Some(TrackMetadata {
        title,
        artist,
        album_artist,
        album,
        genres: tag.map(read_genres).unwrap_or_default(),
        year,
        track_number,
        disc_number,
        duration_secs,
        file_path: file_path.to_string(),
        has_cover_art,
        cover_art_hash: None,
        blurhash,
        file_format,
        bitrate,
        sample_rate,
        file_size,
    })
}

// Full metadata extraction with cover art
fn extract_metadata_with_art(file_path: &str, resolved: &Path) -> Option<TrackMetadataWithArt> {
    crate::parse_guard::guard(file_path, || {
        extract_metadata_with_art_unguarded(file_path, resolved)
    })
    .map_err(|error| eprintln!("{}", error))
    .ok()
    .flatten()
}

fn extract_metadata_with_art_unguarded(
    file_path: &str,
    resolved: &Path,
) -> Option<TrackMetadataWithArt> {
    let path = Path::new(file_path);

    let mut file = open_resolved_file(resolved).ok()?;
    let tagged_file = read_audio_tags(&mut file, resolved).ok()?;

    let properties = tagged_file.properties();
    let duration_secs = properties.duration().as_secs_f64();
    let bitrate = properties.audio_bitrate();
    let sample_rate = properties.sample_rate();

    let tag = tagged_file
        .primary_tag()
        .or_else(|| tagged_file.first_tag());

    let (title, artist, album_artist, album, year, track_number, disc_number) =
        if let Some(tag) = tag {
            let title = tag.title().map(|s| s.to_string()).unwrap_or_else(|| {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Unknown")
                    .to_string()
            });

            let artist = tag
                .artist()
                .map(|s| s.to_string())
                .unwrap_or_else(|| "Unknown Artist".to_string());
            let album_artist = tag
                .get_string(&lofty::tag::ItemKey::AlbumArtist)
                .map(|s| s.to_string())
                .filter(|s| !s.trim().is_empty());

            let album = tag
                .album()
                .map(|s| s.to_string())
                .unwrap_or_else(|| "Unknown Album".to_string());

            let year = tag.year().map(|y| y as i32);

            (
                title,
                artist,
                album_artist,
                album,
                year,
                tag.track(),
                tag.disk(),
            )
        } else {
            let title = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Unknown")
                .to_string();

            (
                title,
                "Unknown Artist".to_string(),
                None,
                "Unknown Album".to_string(),
                None,
                None,
                None,
            )
        };
    let picture = first_picture(&tagged_file);
    let cover_art = picture.map(|pic| STANDARD.encode(pic.data()));
    let blurhash = picture.and_then(|pic| generate_blurhash_from_bytes(pic.data()));

    let file_format = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_uppercase())
        .unwrap_or_else(|| "UNKNOWN".to_string());
    let file_size = file.metadata().ok().map(|m| m.len());

    Some(TrackMetadataWithArt {
        title,
        artist,
        album_artist,
        album,
        genres: tag.map(read_genres).unwrap_or_default(),
        year,
        track_number,
        disc_number,
        duration_secs,
        file_path: file_path.to_string(),
        cover_art,
        blurhash,
        file_format,
        bitrate,
        sample_rate,
        file_size,
    })
}

fn extract_palette_from_bytes(bytes: &[u8]) -> Option<CoverArtPalette> {
    let image = decode_untrusted_image(bytes).ok()?.to_rgba8();
    let thumb = image::imageops::thumbnail(&image, 12, 12);
    let (width, height) = thumb.dimensions();

    let mut sum_primary = [0u64; 3];
    let mut sum_secondary = [0u64; 3];
    let mut sum_all = [0u64; 3];
    let mut count_primary = 0u64;
    let mut count_secondary = 0u64;
    let mut count_all = 0u64;

    for y in 0..height {
        for x in 0..width {
            let pixel = thumb.get_pixel(x, y).0;
            if pixel[3] < 10 {
                continue;
            }
            sum_all[0] += pixel[0] as u64;
            sum_all[1] += pixel[1] as u64;
            sum_all[2] += pixel[2] as u64;
            count_all += 1;

            if x < width / 2 && y < height / 2 {
                sum_primary[0] += pixel[0] as u64;
                sum_primary[1] += pixel[1] as u64;
                sum_primary[2] += pixel[2] as u64;
                count_primary += 1;
            } else if x >= width / 2 && y >= height / 2 {
                sum_secondary[0] += pixel[0] as u64;
                sum_secondary[1] += pixel[1] as u64;
                sum_secondary[2] += pixel[2] as u64;
                count_secondary += 1;
            }
        }
    }

    if count_all == 0 {
        return None;
    }

    let average = |sum: [u64; 3], count: u64| -> (u8, u8, u8) {
        (
            (sum[0] / count) as u8,
            (sum[1] / count) as u8,
            (sum[2] / count) as u8,
        )
    };

    let primary = if count_primary > 0 {
        average(sum_primary, count_primary)
    } else {
        average(sum_all, count_all)
    };
    let secondary = if count_secondary > 0 {
        average(sum_secondary, count_secondary)
    } else {
        average(sum_all, count_all)
    };

    let to_hex = |(r, g, b): (u8, u8, u8)| format!("#{:02X}{:02X}{:02X}", r, g, b);

    Some(CoverArtPalette {
        primary: to_hex(primary),
        secondary: to_hex(secondary),
    })
}

/// Blurhashes computed this session, keyed by artwork hash. Tracks of one album share the same
/// embedded picture, so a scan decodes each distinct artwork once instead of once per track.
const BLURHASH_CACHE_LIMIT: usize = 4096;
static BLURHASH_CACHE: std::sync::LazyLock<
    parking_lot::Mutex<std::collections::HashMap<String, Option<String>>>,
> = std::sync::LazyLock::new(|| parking_lot::Mutex::new(std::collections::HashMap::new()));

fn cached_blurhash(bytes: &[u8], compute: impl FnOnce(&[u8]) -> Option<String>) -> Option<String> {
    let key = ImageCache::hash_image_data(bytes);
    if let Some(found) = BLURHASH_CACHE.lock().get(&key) {
        return found.clone();
    }
    let blurhash = compute(bytes);
    let mut cache = BLURHASH_CACHE.lock();
    if cache.len() >= BLURHASH_CACHE_LIMIT {
        cache.clear();
    }
    cache.insert(key, blurhash.clone());
    blurhash
}

fn generate_blurhash_from_bytes(bytes: &[u8]) -> Option<String> {
    cached_blurhash(bytes, |bytes| {
        let img = decode_untrusted_image(bytes).ok()?;
        // Resize for faster processing
        let thumb = img.thumbnail(64, 64).to_rgba8();
        let (tw, th) = thumb.dimensions();
        blurhash::encode(4, 3, tw, th, &thumb.into_raw()).ok()
    })
}

fn ensure_metadata_path_allowed(
    file_path: &str,
    roots: &[PathBuf],
    action: &str,
) -> Result<PathBuf, String> {
    ensure_existing_path_allowed(Path::new(file_path), roots, action)
}

fn allowed_metadata_paths(
    file_paths: Vec<String>,
    roots: &[PathBuf],
    action: &str,
) -> Vec<(String, PathBuf)> {
    file_paths
        .into_iter()
        .filter_map(
            |path| match ensure_metadata_path_allowed(&path, roots, action) {
                Ok(resolved) => Some((path, resolved)),
                Err(error) => {
                    eprintln!("Skipped metadata path: {error}");
                    None
                }
            },
        )
        .collect()
}

#[tauri::command]
pub async fn get_track_metadata(
    file_path: String,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<TrackMetadata, String> {
    let roots_state = roots_state.inner().clone();
    spawn_blocking(move || {
        let resolved = ensure_path_allowed_by_state(
            Path::new(&file_path),
            &roots_state.read(),
            "read track metadata",
        )?;
        crate::audio::check_playable_audio(&resolved)?;
        extract_metadata_fast(&file_path, &resolved)
            .ok_or_else(|| format!("Failed to read metadata from: {}", file_path))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_cover_art_with_blurhash(
    file_path: String,
    cache: tauri::State<'_, SharedImageCache>,
    db: tauri::State<'_, SharedDatabase>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<Option<(String, Option<String>)>, String> {
    let cache = cache.inner().clone();
    let db = db.inner().clone();
    let roots = roots_state.inner().read().roots.clone();

    spawn_blocking(move || {
        let resolved = ensure_metadata_path_allowed(&file_path, &roots, "read cover art")?;
        let normalized_path = normalize_path(&file_path);

        if let Some(hash) = db.get_cover_art_hash(&normalized_path).unwrap_or(None) {
            if cache.has_thumbnail(&hash) {
                // Should also try to get blurhash from DB if we added it to tracks
                // For now just return the hash.
                return Ok(Some((hash, None)));
            }
        }

        let tagged_file = read_resolved_audio_tags(&resolved)?;

        if let Some(picture) = first_picture(&tagged_file) {
            let data = picture.data();
            let hash = cache.generate_thumbnails(data)?;
            let blurhash = generate_blurhash_from_bytes(data);

            let _ = db.set_cover_art_hash(&normalized_path, &hash);
            // We might need a db.set_blurhash too, but usually it's part of track metadata scan

            return Ok(Some((hash, blurhash)));
        }

        Ok(None)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn resolve_cover_art(
    file_path: String,
    preferred_hash: Option<String>,
    size: String,
    cache: tauri::State<'_, SharedImageCache>,
    db: tauri::State<'_, SharedDatabase>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<CoverArtResolution, String> {
    if !is_valid_thumbnail_size(&size) {
        return Ok(CoverArtResolution {
            status: "invalidRequest".to_string(),
            hash: None,
            size,
            cache_available: false,
            regenerated: false,
            failure_reason: Some("unsupportedSize".to_string()),
        });
    }

    let cache = cache.inner().clone();
    let db = db.inner().clone();
    let roots = roots_state.inner().read().roots.clone();

    spawn_blocking(move || {
        if let Some(hash) = preferred_hash.as_deref() {
            if cache.has_valid_thumbnail(hash, &size) {
                return Ok(CoverArtResolution {
                    status: "ready".to_string(),
                    hash: Some(hash.to_string()),
                    size,
                    cache_available: true,
                    regenerated: false,
                    failure_reason: None,
                });
            }
        }

        let normalized_path = normalize_path(&file_path);
        if let Some(hash) = db.get_cover_art_hash(&normalized_path).unwrap_or(None) {
            if cache.has_valid_thumbnail(&hash, &size) {
                return Ok(CoverArtResolution {
                    status: "ready".to_string(),
                    hash: Some(hash),
                    size,
                    cache_available: true,
                    regenerated: false,
                    failure_reason: None,
                });
            }
        }

        let resolved = match ensure_metadata_path_allowed(&file_path, &roots, "repair cover art") {
            Ok(resolved) => resolved,
            Err(error) => {
                return Ok(CoverArtResolution {
                    status: "sourceUnavailable".to_string(),
                    hash: preferred_hash,
                    size,
                    cache_available: false,
                    regenerated: false,
                    failure_reason: Some(if error.contains("no library roots") {
                        "missingLibraryGrant".to_string()
                    } else {
                        "sourceAccessDenied".to_string()
                    }),
                })
            }
        };

        let tagged_file = read_resolved_audio_tags(&resolved)?;
        let Some(picture) = first_picture(&tagged_file) else {
            return Ok(CoverArtResolution {
                status: "noArt".to_string(),
                hash: None,
                size,
                cache_available: false,
                regenerated: false,
                failure_reason: None,
            });
        };

        let hash = cache.generate_thumbnails(picture.data())?;
        db.set_cover_art_hash(&normalized_path, &hash)
            .map_err(|error| format!("Failed to persist repaired cover art hash: {}", error))?;

        Ok(CoverArtResolution {
            status: "ready".to_string(),
            hash: Some(hash),
            size,
            cache_available: true,
            regenerated: true,
            failure_reason: None,
        })
    })
    .await
    .map_err(|error| error.to_string())?
}

// Batch metadata loading - fast, no cover art
#[tauri::command]
pub async fn get_batch_metadata(
    file_paths: Vec<String>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<Vec<TrackMetadata>, String> {
    let roots = roots_state.inner().read().roots.clone();
    spawn_blocking(move || {
        let file_paths = allowed_metadata_paths(file_paths, &roots, "read track metadata");
        run_with_pool(metadata_pool(), || {
            file_paths
                .par_iter()
                .filter_map(|(path, resolved)| {
                    crate::audio::check_playable_audio(resolved).ok()?;
                    extract_metadata_fast(path, resolved)
                })
                .collect()
        })
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_cover_art_data(
    file_path: String,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<Option<(String, String)>, String> {
    let roots = roots_state.inner().read().roots.clone();
    spawn_blocking(move || {
        let resolved = ensure_metadata_path_allowed(&file_path, &roots, "read cover art data")?;
        let tagged_file = read_resolved_audio_tags(&resolved)?;

        if let Some(picture) = first_picture(&tagged_file) {
            let mime = picture
                .mime_type()
                .map(|m| m.to_string())
                .unwrap_or_else(|| "image/jpeg".to_string());
            let encoded = STANDARD.encode(picture.data());
            return Ok(Some((mime, encoded)));
        }

        Ok(None)
    })
    .await
    .map_err(|e| e.to_string())?
}

// Batch metadata loading with cover art - for visible items only
#[tauri::command]
pub async fn get_batch_metadata_with_art(
    file_paths: Vec<String>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<Vec<TrackMetadataWithArt>, String> {
    let roots = roots_state.inner().read().roots.clone();
    spawn_blocking(move || {
        let file_paths = allowed_metadata_paths(file_paths, &roots, "read track metadata with art");
        run_with_pool(art_pool(), || {
            file_paths
                .par_iter()
                .filter_map(|(path, resolved)| extract_metadata_with_art(path, resolved))
                .collect()
        })
    })
    .await
    .map_err(|e| e.to_string())
}

// Get cover art for multiple files in batch
#[tauri::command]
pub async fn get_batch_cover_art(
    file_paths: Vec<String>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<Vec<(String, Option<String>)>, String> {
    let roots = roots_state.inner().read().roots.clone();
    spawn_blocking(move || {
        let file_paths = allowed_metadata_paths(file_paths, &roots, "read batch cover art");
        run_with_pool(art_pool(), || {
            file_paths
                .par_iter()
                .map(|(path, resolved)| {
                    let art = crate::parse_guard::guard(path, || {
                        read_resolved_audio_tags(resolved).ok().and_then(|file| {
                            first_picture(&file).map(|pic| STANDARD.encode(pic.data()))
                        })
                    })
                    .ok()
                    .flatten();
                    (path.clone(), art)
                })
                .collect()
        })
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_cover_art_palette(
    file_path: String,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<Option<CoverArtPalette>, String> {
    let roots = roots_state.inner().read().roots.clone();
    spawn_blocking(move || {
        let resolved = ensure_metadata_path_allowed(&file_path, &roots, "read cover art palette")?;
        let tagged_file = read_resolved_audio_tags(&resolved)?;

        if let Some(picture) = first_picture(&tagged_file) {
            return Ok(extract_palette_from_bytes(picture.data()));
        }

        Ok(None)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Precompute cover art hashes and thumbnails for a batch of files.
/// Returns (file_path, hash) so the frontend can cache without re-decoding.
#[tauri::command]
pub async fn generate_cover_art_hashes(
    file_paths: Vec<String>,
    cache: tauri::State<'_, SharedImageCache>,
    db: tauri::State<'_, SharedDatabase>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<Vec<CoverArtHashResult>, String> {
    let cache = cache.inner().clone();
    let db = db.inner().clone();
    let roots = roots_state.inner().read().roots.clone();

    spawn_blocking(move || {
        let file_paths = allowed_metadata_paths(file_paths, &roots, "generate cover art hashes");
        run_with_pool(art_pool(), || {
            file_paths
                .par_iter()
                .map(|(path, resolved)| {
                    let normalized_path = normalize_path(path);

                    if let Some(existing) = db.get_cover_art_hash(&normalized_path).unwrap_or(None)
                    {
                        if cache.has_thumbnail(&existing) {
                            // We don't have blurhash in DB easily here, so we might re-scan it or return None
                            return (path.clone(), Some((existing, None)));
                        }
                    }

                    let picture = crate::parse_guard::guard(path, || {
                        read_resolved_audio_tags(resolved)
                            .ok()
                            .and_then(|file| first_picture(&file).cloned())
                    })
                    .ok()
                    .flatten();

                    let result = picture.as_ref().and_then(|pic| {
                        let hash = cache.generate_thumbnails(pic.data()).ok()?;
                        let blurhash = generate_blurhash_from_bytes(pic.data());
                        Some((hash, blurhash))
                    });

                    if let Some((ref hash, _)) = result {
                        let _ = db.set_cover_art_hash(&normalized_path, hash);
                    }

                    (path.clone(), result)
                })
                .collect()
        })
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_cover_art(
    file_path: String,
    cache: tauri::State<'_, SharedImageCache>,
    db: tauri::State<'_, SharedDatabase>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<Option<String>, String> {
    let res = get_cover_art_with_blurhash(file_path, cache, db, roots_state).await?;
    Ok(res.map(|(hash, _)| hash))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn reads_opus_metadata_from_an_ogg_path() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/stereo-100ms-opus.ogg");
        let metadata =
            extract_metadata_fast(path.to_str().unwrap(), &path).expect("read Opus tags");
        assert!((metadata.duration_secs - 0.1).abs() < 1e-9);
        assert_eq!(metadata.sample_rate, Some(48_000));
    }

    fn temp_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("tarab-metadata-{}-{}", name, nonce));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn blurhash_is_computed_once_per_distinct_artwork() {
        // Regression for AR-08: every track decoded its full-resolution artwork for a blurhash.
        let artwork = b"tarab-blurhash-cache-test-artwork".to_vec();
        let mut computed = 0;
        for _ in 0..3 {
            let result = cached_blurhash(&artwork, |_| {
                computed += 1;
                Some("LKO2?U%2Tw=w".to_string())
            });
            assert_eq!(result.as_deref(), Some("LKO2?U%2Tw=w"));
        }
        assert_eq!(computed, 1);
    }

    #[test]
    fn metadata_path_validation_rejects_paths_outside_library_roots() {
        let allowed_root = temp_dir("allowed");
        let outside_root = temp_dir("outside");
        let outside_file = outside_root.join("outside.mp3");
        fs::write(&outside_file, b"not audio").expect("write outside file");
        let roots = vec![fs::canonicalize(&allowed_root).expect("canonical root")];

        let result = ensure_metadata_path_allowed(
            &outside_file.to_string_lossy(),
            &roots,
            "read track metadata",
        );

        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .contains("outside configured library roots"));

        let _ = fs::remove_dir_all(allowed_root);
        let _ = fs::remove_dir_all(outside_root);
    }

    #[test]
    fn metadata_path_filter_keeps_allowed_paths_only() {
        let allowed_root = temp_dir("allowed");
        let outside_root = temp_dir("outside");
        let allowed_file = allowed_root.join("inside.mp3");
        let outside_file = outside_root.join("outside.mp3");
        fs::write(&allowed_file, b"not audio").expect("write allowed file");
        fs::write(&outside_file, b"not audio").expect("write outside file");
        let roots = vec![fs::canonicalize(&allowed_root).expect("canonical root")];

        let filtered = allowed_metadata_paths(
            vec![
                allowed_file.to_string_lossy().to_string(),
                outside_file.to_string_lossy().to_string(),
            ],
            &roots,
            "read track metadata",
        );

        assert_eq!(
            filtered,
            vec![(
                allowed_file.to_string_lossy().into_owned(),
                fs::canonicalize(&allowed_file).unwrap(),
            )]
        );

        let _ = fs::remove_dir_all(allowed_root);
        let _ = fs::remove_dir_all(outside_root);
    }

    fn write_test_wav(path: &Path) {
        // One second of 16-bit mono PCM at 8 kHz.
        let sample_bytes = 16_000_u32;
        let mut wave = Vec::from(&b"RIFF"[..]);
        wave.extend((36 + sample_bytes).to_le_bytes());
        wave.extend_from_slice(b"WAVEfmt ");
        wave.extend(16_u32.to_le_bytes());
        wave.extend([1, 0, 1, 0]);
        wave.extend(8_000_u32.to_le_bytes());
        wave.extend(sample_bytes.to_le_bytes());
        wave.extend([2, 0, 16, 0]);
        wave.extend_from_slice(b"data");
        wave.extend(sample_bytes.to_le_bytes());
        wave.resize(wave.len() + sample_bytes as usize, 0);
        fs::write(path, wave).expect("write WAV");
    }

    #[test]
    fn metadata_reads_the_resolved_file_and_keeps_its_display_identity() {
        let dir = temp_dir("display-identity");
        let approved = dir.join("recording.wav");
        write_test_wav(&approved);
        let resolved = fs::canonicalize(&approved).unwrap();
        let display_path = dir.join("My recording.wav");
        let display_path = display_path.to_str().unwrap();

        let metadata = extract_metadata_fast(display_path, &resolved).unwrap();
        assert_eq!(metadata.file_path, display_path);
        assert_eq!(metadata.title, "My recording");
        assert_eq!(metadata.duration_secs, 1.0);
        assert_eq!(
            metadata.file_size,
            Some(fs::metadata(&approved).unwrap().len())
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tagged_audio_metadata_keeps_multiple_genres() {
        let dir = temp_dir("genres");
        let path = dir.join("genres.wav");
        write_test_wav(&path);

        let mut tag = lofty::id3::v2::Id3v2Tag::new();
        tag.set_genre(" Rock \0Jazz; R&B/Soul; rock; ".to_string());
        tag.save_to_path(&path, lofty::config::WriteOptions::default())
            .expect("write genres to file");

        let display_path = path.to_str().expect("display path");
        let resolved = fs::canonicalize(&path).expect("resolve metadata fixture");
        let track = extract_metadata_fast(display_path, &resolved).expect("read track metadata");
        let with_art =
            extract_metadata_with_art(display_path, &resolved).expect("read with artwork");
        let expected = serde_json::json!(["Rock", "Jazz", "R&B/Soul"]);
        assert_eq!(serde_json::to_value(track).unwrap()["genres"], expected);
        assert_eq!(serde_json::to_value(with_art).unwrap()["genres"], expected);
        fs::remove_dir_all(dir).unwrap();
    }
}
