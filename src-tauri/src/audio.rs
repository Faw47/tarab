use parking_lot::Mutex;
use rodio::{OutputStream, OutputStreamHandle, Sink, Source};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use symphonia::core::audio::{AudioBufferRef, SampleBuffer};
use symphonia::core::codecs::Decoder as SymphoniaDecoder;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::formats::{FormatOptions, FormatReader, Packet, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::{Time, TimeBase};
use symphonia::default::get_probe;
use tauri::{AppHandle, Emitter};

use crate::file_ops::{
    ensure_existing_path_allowed, submit_authorized_playback, SharedLibraryRoots,
};

mod crossfade;
mod device;
mod events;
mod opus;
mod source;
mod state;

use crossfade::{apply_crossfade_step, normalized_progress, CrossfadeState};
use device::{default_output_device_name, ensure_output_stream, open_output_stream, OutputWatch};
pub use device::{enumerate_output_devices, AudioOutputDeviceInfo};
pub use events::PlaybackEndedPayload;
use events::{
    emit_playback_error, emit_playback_transition, PlaybackNearEndEvent, PlaybackPositionEvent,
    PlaybackTransition,
};
pub(crate) use source::{check_playable_audio, open_waveform_source};
use source::{
    play_with_source, prepare_playback_source, prepare_source, GaplessHandoffSource, PlaybackStart,
};
pub use state::PlaybackState;
use state::{playback_identity, BoosterGain};

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
enum PlaybackStartStage {
    Preflight,
    Decode,
    Stream,
}

#[derive(serde::Serialize)]
pub struct PlaybackStartError {
    stage: PlaybackStartStage,
    message: String,
}

impl PlaybackStartError {
    fn new(stage: PlaybackStartStage, message: impl Into<String>) -> Self {
        Self {
            stage,
            message: message.into(),
        }
    }
}

type SourceStartResult = Result<Option<u64>, PlaybackStartError>;
type PendingSourceStart = tauri::async_runtime::Receiver<SourceStartResult>;

struct CrossfadeRequest {
    duration: Duration,
    expected_generation: u64,
}

enum AudioCommand {
    StartSource {
        file_path: String,
        resolved_path: PathBuf,
        start_pos: Option<f64>,
        generation: u64,
        crossfade: Option<CrossfadeRequest>,
        reply: tauri::async_runtime::Sender<SourceStartResult>,
    },
    Pause,
    Resume,
    Stop {
        generation: u64,
    },
    Seek {
        position_secs: f64,
        expected_file_path: Option<String>,
    },
    SetVolume(f32),
    SetVolumeRamp {
        from: f32,
        to: f32,
        duration_ms: u64,
    },
    SetSpeed(f32),
    SetCrossfade(f32),
    SetBooster(f32),
    SetOutputDevice(Option<String>),
    /// Sent by the output watch: reopen the current device choice after a lost device or a new
    /// system default. Unlike a user switch, a failure stops playback.
    RecoverOutput,
    PreloadNext(Option<(String, PathBuf, u64)>),
    SourceRenamed {
        old_path: String,
        old_resolved: PathBuf,
        new_path: PathBuf,
    },
    /// Sent by the mixer thread when a gapless follow-on track plays its first sample, so the
    /// IPC emits happen on the audio thread instead of the real-time mixer.
    GaplessHandoffStarted {
        ended: PlaybackEndedPayload,
        next_generation: u64,
        next_path: String,
        next_resolved_path: PathBuf,
        duration: f64,
        start_position: f64,
        sample_rate: u32,
        channels: u16,
        outgoing_counter: Arc<AtomicU64>,
        incoming_counter: Arc<AtomicU64>,
    },
}

fn coalesce_queued_seeks(
    mut position: f64,
    expected_file_path: Option<&str>,
    receiver: &Receiver<AudioCommand>,
) -> (f64, Option<AudioCommand>) {
    // Bound the drain so a continuous stream of seeks cannot starve the output loop.
    for _ in 0..64 {
        match receiver.try_recv() {
            Ok(AudioCommand::Seek {
                position_secs,
                expected_file_path: ref next_path,
            }) if next_path.as_deref() == expected_file_path => position = position_secs,
            Ok(other) => return (position, Some(other)),
            Err(_) => break,
        }
    }
    (position, None)
}

pub struct AudioManager {
    command_sender: Sender<AudioCommand>,
    pub playback_state: Arc<Mutex<PlaybackState>>,
    active_emitted_samples: Arc<Mutex<Arc<AtomicU64>>>,
    next_generation: AtomicU64,
}

struct VolumeRampState {
    from: f32,
    to: f32,
    start: Instant,
    duration: Duration,
}

fn position_from_samples(state: &PlaybackState, emitted_samples: u64) -> f64 {
    if state.position_sample_rate == 0 || state.position_channels == 0 {
        return state.start_position;
    }
    let sample_rate = state.position_sample_rate as f64;
    let channels = state.position_channels as f64;
    state.start_position + (emitted_samples as f64 / (sample_rate * channels))
}

fn take_near_end_event(
    state: &mut PlaybackState,
    current_position: f64,
) -> Option<PlaybackNearEndEvent> {
    let remaining = state.duration - current_position;
    // Crossfade runs in wall-clock time, while the position and event payload use track time.
    let remaining_playback_time = remaining / f64::from(state.speed);
    let threshold = f64::from(state.crossfade_secs) + 0.25;
    if !remaining_playback_time.is_finite() || !threshold.is_finite() {
        return None;
    }
    if remaining_playback_time > threshold + 0.5 {
        // Rearm after playback moves away from the end (for example after a seek).
        state.warned_near_end = false;
    }
    if state.duration <= 0.0 || state.warned_near_end || remaining_playback_time > threshold {
        return None;
    }

    state.warned_near_end = true;
    Some(PlaybackNearEndEvent {
        generation: state.generation,
        remaining: remaining.max(0.0),
    })
}

fn retire_playback_source(
    generation: u64,
    state: &Mutex<PlaybackState>,
    pending_gapless: &Mutex<Option<String>>,
    active_emitted: &Arc<Mutex<Arc<AtomicU64>>>,
    crossfade: &mut Option<CrossfadeState>,
    sink: &mut Option<Sink>,
    volume_ramp: &mut Option<VolumeRampState>,
) {
    state.lock().clear_source(generation);
    *pending_gapless.lock() = None;
    if let Some(source) = sink.take() {
        source.stop();
    }
    if let Some(active) = crossfade.take() {
        active.outgoing_sink.stop();
    }
    *volume_ramp = None;
    reset_active_counter(active_emitted);
}

/// After an automatic output reopen fails, stop playback instead of leaving a sink on a dead or
/// stale stream "playing" while the renderer shows the deviceSwitch error as stopped. The stream is
/// dropped so the next Play opens a fresh one.
#[allow(clippy::too_many_arguments)]
fn stop_after_failed_recovery(
    state: &Arc<Mutex<PlaybackState>>,
    pending_gapless_path: &Arc<Mutex<Option<String>>>,
    active_emitted: &Arc<Mutex<Arc<AtomicU64>>>,
    crossfade_state: &mut Option<CrossfadeState>,
    current_sink: &mut Option<Sink>,
    volume_ramp: &mut Option<VolumeRampState>,
    stream_bundle: &mut Option<(OutputStream, OutputStreamHandle)>,
) {
    {
        let mut state = state.lock();
        state.is_playing = false;
        state.is_paused = false;
    }
    *pending_gapless_path.lock() = None;
    if let Some(active) = crossfade_state.take() {
        active.outgoing_sink.stop();
    }
    if let Some(sink) = current_sink.take() {
        sink.stop();
    }
    reset_active_counter(active_emitted);
    *volume_ramp = None;
    *stream_bundle = None;
}

fn reset_active_counter(slot: &Arc<Mutex<Arc<AtomicU64>>>) {
    let counter = slot.lock().clone();
    counter.store(0, Ordering::Relaxed);
}

fn set_active_counter(slot: &Arc<Mutex<Arc<AtomicU64>>>, counter: Arc<AtomicU64>) {
    counter.store(0, Ordering::Relaxed);
    *slot.lock() = counter;
}

fn apply_volume_ramp_step(
    ramp: &mut Option<VolumeRampState>,
    state: &Arc<Mutex<PlaybackState>>,
    sink: Option<&Sink>,
) {
    let Some(current) = ramp.as_ref() else {
        return;
    };

    let elapsed = current.start.elapsed();
    let progress = normalized_progress(elapsed, current.duration);
    let value = current.from + (current.to - current.from) * progress;

    {
        let mut playback_state = state.lock();
        playback_state.volume = value.clamp(0.0, 1.0);
    }
    if let Some(active_sink) = sink {
        active_sink.set_volume(value.clamp(0.0, 1.0));
    }

    if progress >= 1.0 {
        *ramp = None;
    }
}

impl AudioManager {
    pub fn new(app: AppHandle) -> Self {
        let (sender, receiver) = channel::<AudioCommand>();
        let playback_state = Arc::new(Mutex::new(PlaybackState::default()));
        let emitted_samples = Arc::new(AtomicU64::new(0));
        let active_emitted_samples = Arc::new(Mutex::new(Arc::clone(&emitted_samples)));
        let state_clone = Arc::clone(&playback_state);
        let is_running = Arc::new(std::sync::atomic::AtomicBool::new(true));

        // Emit position updates (100ms) from decoded sample counts for accuracy.
        let app_clone = app.clone();
        let position_state_clone = Arc::clone(&playback_state);
        let active_emitted_for_position = Arc::clone(&active_emitted_samples);
        let position_is_running = Arc::clone(&is_running);
        thread::spawn(move || {
            let mut last_emitted = 0.0;
            while position_is_running.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(100));

                let mut position_to_emit = None;
                let near_end_to_emit;
                {
                    let mut state = position_state_clone.lock();
                    if !state.is_playing || state.is_paused {
                        drop(state);
                        // Sleep longer while idle to reduce CPU wakeups.
                        thread::sleep(Duration::from_millis(400));
                        continue;
                    }

                    let emitted = {
                        let counter = active_emitted_for_position.lock().clone();
                        counter.load(Ordering::Relaxed)
                    };
                    let current_pos = position_from_samples(&state, emitted);
                    near_end_to_emit = take_near_end_event(&mut state, current_pos);

                    if (current_pos - last_emitted).abs() >= 0.05 {
                        position_to_emit = Some(PlaybackPositionEvent {
                            generation: state.generation,
                            position: current_pos,
                        });
                        last_emitted = current_pos;
                    }
                }

                if let Some(payload) = position_to_emit {
                    let _ = app_clone.emit("playback-position", payload);
                }
                if let Some(payload) = near_end_to_emit {
                    let _ = app_clone.emit("playback-near-end", payload);
                }
            }
        });

        // Spawn dedicated audio thread
        let app_for_audio = app.clone();
        let active_emitted_for_audio = Arc::clone(&active_emitted_samples);
        let pending_gapless_path = Arc::new(Mutex::new(None::<String>));
        let pending_gapless_path_thread = Arc::clone(&pending_gapless_path);
        let audio_is_running = Arc::clone(&is_running);
        // The mixer's gapless handoff and the output watch post commands back to this loop.
        let loop_sender = sender.clone();
        thread::spawn(move || {
            let mut stream_bundle: Option<(OutputStream, OutputStreamHandle)> =
                match open_output_stream(None) {
                    Ok(pair) => Some(pair),
                    Err(e) => {
                        eprintln!("Failed to create audio stream: {}", e);
                        emit_playback_error(
                            &app_for_audio,
                            "",
                            0,
                            "stream",
                            format!("Failed to create audio stream: {}", e),
                            false,
                        );
                        None
                    }
                };

            // Keep the command loop alive without a device: Play, crossfade and seek reopen
            // the stream on demand, and SetOutputDevice installs a new one.
            let mut preferred_device: Option<String> = None;

            let mut current_sink: Option<Sink> = None;
            let mut crossfade_state: Option<CrossfadeState> = None;
            let mut volume_ramp: Option<VolumeRampState> = None;
            let mut output_watch = OutputWatch::new(Instant::now());
            let mut had_stream = false;
            let mut handled_command = false;
            let mut deferred_command = None;

            loop {
                // A long command (a slow decode or seek) is not an output stall: count the time
                // spent handling it as activity.
                if handled_command {
                    output_watch.note_activity(Instant::now());
                    handled_command = false;
                }
                let next = deferred_command
                    .take()
                    .map(Ok)
                    .unwrap_or_else(|| receiver.recv_timeout(Duration::from_millis(20)));
                match next {
                    Ok(command) => {
                        handled_command = true;
                        match command {
                            AudioCommand::StartSource {
                                file_path,
                                resolved_path,
                                start_pos,
                                generation,
                                crossfade,
                                reply,
                            } => {
                                let result = (|| {
                                    if let Some(fade) = &crossfade {
                                        let state = state_clone.lock();
                                        if state.generation != fade.expected_generation
                                            || state.is_paused
                                            || crossfade_state.is_some()
                                        {
                                            return Ok(None);
                                        }
                                    }
                                    emit_playback_transition(
                                        &app_for_audio,
                                        generation,
                                        PlaybackTransition::Loading,
                                        Some(file_path.clone()),
                                        None,
                                        true,
                                    );
                                    let emitted = Arc::new(AtomicU64::new(0));
                                    let (source, duration, actual_start) = prepare_playback_source(
                                        &resolved_path,
                                        start_pos.unwrap_or(0.0),
                                        &state_clone,
                                        &emitted,
                                    )
                                    .map_err(|error| {
                                        PlaybackStartError::new(PlaybackStartStage::Decode, error)
                                    })?;
                                    ensure_output_stream(&mut stream_bundle, || {
                                        open_output_stream(preferred_device.as_deref())
                                            .or_else(|_| open_output_stream(None))
                                    })
                                    .map_err(|error| {
                                        PlaybackStartError::new(PlaybackStartStage::Stream, error)
                                    })?;
                                    let (_, stream_handle) =
                                        stream_bundle.as_ref().ok_or_else(|| {
                                            PlaybackStartError::new(
                                                PlaybackStartStage::Stream,
                                                "Audio output is not available",
                                            )
                                        })?;
                                    let fade_duration =
                                        crossfade.map(|fade| fade.duration).filter(|duration| {
                                            !duration.is_zero() && current_sink.is_some()
                                        });
                                    let new_sink = play_with_source(
                                        stream_handle,
                                        source,
                                        &state_clone,
                                        &active_emitted_for_audio,
                                        PlaybackStart {
                                            file_path: &file_path,
                                            resolved_path: &resolved_path,
                                            duration,
                                            start_secs: actual_start,
                                            generation,
                                            initial_volume: fade_duration.map(|_| 0.0),
                                            initially_paused: false,
                                        },
                                    )
                                    .ok_or_else(|| {
                                        PlaybackStartError::new(
                                            PlaybackStartStage::Stream,
                                            "Failed to initialize audio output stream",
                                        )
                                    })?;

                                    // The old source is still intact until the new sink is ready.
                                    *pending_gapless_path_thread.lock() = None;
                                    if let Some(active) = crossfade_state.take() {
                                        active.outgoing_sink.stop();
                                    }
                                    if let Some(outgoing_sink) = current_sink.replace(new_sink) {
                                        if let Some(fade_duration) = fade_duration {
                                            crossfade_state = Some(CrossfadeState::new(
                                                outgoing_sink,
                                                fade_duration,
                                                generation,
                                                file_path.clone(),
                                                Instant::now(),
                                            ));
                                        } else {
                                            outgoing_sink.stop();
                                        }
                                    }
                                    volume_ramp = None;
                                    emit_playback_transition(
                                        &app_for_audio,
                                        generation,
                                        if fade_duration.is_some() {
                                            PlaybackTransition::CrossfadeStarted
                                        } else {
                                            PlaybackTransition::Playing
                                        },
                                        Some(file_path),
                                        None,
                                        true,
                                    );
                                    Ok(Some(generation))
                                })();
                                let _ = reply.try_send(result);
                            }
                            AudioCommand::Seek {
                                position_secs,
                                expected_file_path,
                            } => {
                                let (position_secs, next) = coalesce_queued_seeks(
                                    position_secs,
                                    expected_file_path.as_deref(),
                                    &receiver,
                                );
                                deferred_command = next;
                                let target_position = position_secs.max(0.0);
                                let (
                                    generation,
                                    active_path,
                                    resolved_path,
                                    was_paused,
                                    had_sink,
                                    duration,
                                ) = {
                                    let state = state_clone.lock();
                                    (
                                        state.generation,
                                        state.current_file.clone().unwrap_or_default(),
                                        state.resolved_file.clone(),
                                        state.is_paused,
                                        current_sink.is_some(),
                                        state.duration,
                                    )
                                };

                                if active_path.is_empty()
                                    || expected_file_path
                                        .is_some_and(|expected| expected != active_path)
                                {
                                    continue;
                                }
                                let Some(resolved_path) = resolved_path else {
                                    continue;
                                };
                                *pending_gapless_path_thread.lock() = None;
                                if let Some(active) = crossfade_state.take() {
                                    active.outgoing_sink.stop();
                                }

                                let normalized_position = if duration > 0.0 {
                                    target_position.min(duration)
                                } else {
                                    target_position
                                };

                                if !had_sink {
                                    {
                                        let mut state = state_clone.lock();
                                        state.start_position = normalized_position;
                                        state.warned_near_end = false;
                                    }
                                    reset_active_counter(&active_emitted_for_audio);
                                    let _ = app_for_audio.emit(
                                        "playback-seeked",
                                        PlaybackPositionEvent {
                                            generation,
                                            position: normalized_position,
                                        },
                                    );
                                    continue;
                                }

                                if let Err(error) = ensure_output_stream(&mut stream_bundle, || {
                                    open_output_stream(preferred_device.as_deref())
                                        .or_else(|_| open_output_stream(None))
                                }) {
                                    eprintln!("Audio output is not available: {}", error);
                                }
                                let Some((_, stream_handle)) = stream_bundle.as_ref() else {
                                    emit_playback_error(
                                        &app_for_audio,
                                        "",
                                        generation,
                                        "stream",
                                        "Audio output is not available",
                                        false,
                                    );
                                    continue;
                                };

                                if let Some(sink) = current_sink.take() {
                                    sink.stop();
                                }

                                let emitted_for_seek = Arc::new(AtomicU64::new(0));
                                match prepare_source(
                                    &resolved_path,
                                    normalized_position,
                                    &state_clone,
                                    &emitted_for_seek,
                                ) {
                                    Ok((source, updated_duration, actual_start)) => {
                                        if let Some(sink) = play_with_source(
                                            stream_handle,
                                            source,
                                            &state_clone,
                                            &active_emitted_for_audio,
                                            PlaybackStart {
                                                file_path: &active_path,
                                                resolved_path: &resolved_path,
                                                duration: updated_duration,
                                                start_secs: actual_start,
                                                generation,
                                                initial_volume: None,
                                                initially_paused: was_paused,
                                            },
                                        ) {
                                            current_sink = Some(sink);
                                            let _ = app_for_audio.emit(
                                                "playback-seeked",
                                                PlaybackPositionEvent {
                                                    generation,
                                                    position: actual_start,
                                                },
                                            );
                                        } else {
                                            emit_playback_error(
                                                &app_for_audio,
                                                active_path.clone(),
                                                generation,
                                                "stream",
                                                "Failed to resume audio stream after seek",
                                                true,
                                            );
                                        }
                                    }
                                    Err(err) => {
                                        emit_playback_error(
                                            &app_for_audio,
                                            active_path.clone(),
                                            generation,
                                            "seek",
                                            format!("Failed to seek playback: {}", err),
                                            true,
                                        );
                                    }
                                }
                            }
                            AudioCommand::Pause => {
                                if let Some(ref sink) = current_sink {
                                    // Emit after releasing the lock; the mixer and position threads
                                    // must not wait on IPC.
                                    let paused = {
                                        let mut state = state_clone.lock();
                                        (!state.is_paused).then(|| {
                                            state.is_paused = true;
                                            (state.generation, state.current_file.clone())
                                        })
                                    };
                                    if let Some((generation, current_file)) = paused {
                                        sink.pause();
                                        if let Some(active) = crossfade_state.as_mut() {
                                            active.pause(Instant::now());
                                        }
                                        emit_playback_transition(
                                            &app_for_audio,
                                            generation,
                                            PlaybackTransition::Paused,
                                            current_file,
                                            None,
                                            true,
                                        );
                                    }
                                }
                            }
                            AudioCommand::Resume => {
                                if let Some(ref sink) = current_sink {
                                    let resumed = {
                                        let mut state = state_clone.lock();
                                        state.is_paused.then(|| {
                                            state.is_paused = false;
                                            (state.generation, state.current_file.clone())
                                        })
                                    };
                                    if let Some((generation, current_file)) = resumed {
                                        sink.play();
                                        if let Some(active) = crossfade_state.as_mut() {
                                            active.resume(Instant::now());
                                        }
                                        emit_playback_transition(
                                            &app_for_audio,
                                            generation,
                                            PlaybackTransition::Playing,
                                            current_file,
                                            None,
                                            true,
                                        );
                                    }
                                }
                            }
                            AudioCommand::Stop { generation } => {
                                retire_playback_source(
                                    generation,
                                    &state_clone,
                                    &pending_gapless_path_thread,
                                    &active_emitted_for_audio,
                                    &mut crossfade_state,
                                    &mut current_sink,
                                    &mut volume_ramp,
                                );
                            }
                            AudioCommand::SetVolume(volume) => {
                                volume_ramp = None;
                                state_clone.lock().volume = volume;
                                if crossfade_state.is_none() {
                                    if let Some(ref sink) = current_sink {
                                        sink.set_volume(volume);
                                    }
                                }
                            }
                            AudioCommand::SetVolumeRamp {
                                from,
                                to,
                                duration_ms,
                            } => {
                                let clamped_from = from.clamp(0.0, 1.0);
                                let clamped_to = to.clamp(0.0, 1.0);
                                if duration_ms == 0 {
                                    volume_ramp = None;
                                    state_clone.lock().volume = clamped_to;
                                    if crossfade_state.is_none() {
                                        if let Some(ref sink) = current_sink {
                                            sink.set_volume(clamped_to);
                                        }
                                    }
                                } else {
                                    state_clone.lock().volume = clamped_from;
                                    if crossfade_state.is_none() {
                                        if let Some(ref sink) = current_sink {
                                            sink.set_volume(clamped_from);
                                        }
                                    }
                                    volume_ramp = Some(VolumeRampState {
                                        from: clamped_from,
                                        to: clamped_to,
                                        start: Instant::now(),
                                        duration: Duration::from_millis(duration_ms),
                                    });
                                }
                            }
                            AudioCommand::SetSpeed(speed) => {
                                let mut state = state_clone.lock();
                                state.speed = speed;
                                if let Some(ref sink) = current_sink {
                                    sink.set_speed(speed);
                                }
                                if let Some(ref active) = crossfade_state {
                                    active.outgoing_sink.set_speed(speed);
                                }
                            }
                            AudioCommand::SetCrossfade(seconds) => {
                                let mut state = state_clone.lock();
                                state.crossfade_secs = seconds.clamp(0.0, 12.0);
                            }
                            AudioCommand::SetBooster(level) => {
                                state_clone.lock().booster.set(level.clamp(1.0, 2.0));
                            }
                            AudioCommand::PreloadNext(maybe_source) => match maybe_source {
                                None => {
                                    *pending_gapless_path_thread.lock() = None;
                                }
                                Some((path, _, _)) if path.is_empty() => {
                                    *pending_gapless_path_thread.lock() = None;
                                }
                                Some((path, resolved_path, next_generation)) => {
                                    let Some(sink) = current_sink.as_ref() else {
                                        continue;
                                    };
                                    if sink.is_paused() {
                                        continue;
                                    }
                                    if !state_clone.lock().is_playing {
                                        continue;
                                    }
                                    {
                                        let pending = pending_gapless_path_thread.lock();
                                        if pending.as_ref() == Some(&path) {
                                            continue;
                                        }
                                    }
                                    let out_path =
                                        state_clone.lock().current_file.clone().unwrap_or_default();
                                    let outgoing_generation = state_clone.lock().generation;
                                    if out_path.is_empty() {
                                        continue;
                                    }

                                    let emitted_for_next = Arc::new(AtomicU64::new(0));
                                    let prep = prepare_playback_source(
                                        &resolved_path,
                                        0.0,
                                        &state_clone,
                                        &emitted_for_next,
                                    );
                                    let Ok((source2, duration2, actual_start2)) = prep else {
                                        eprintln!("Gapless preload failed to decode: {}", path);
                                        continue;
                                    };

                                    let ch2 = source2.channels();
                                    let sr2 = source2.sample_rate();
                                    let handoff_sender = loop_sender.clone();
                                    let outgoing_counter = active_emitted_for_audio.lock().clone();
                                    let out_clone = out_path.clone();
                                    let next_clone = path.clone();
                                    let cnt_next = Arc::clone(&emitted_for_next);

                                    let handoff = GaplessHandoffSource::new(source2, move || {
                                        let ended = PlaybackEndedPayload {
                                            path: Some(out_clone),
                                            generation: outgoing_generation,
                                            seamless: true,
                                            next_generation: Some(next_generation),
                                            next_path: Some(next_clone.clone()),
                                        };
                                        // The command thread changes source ownership in queue order.
                                        let _ = handoff_sender.send(
                                            AudioCommand::GaplessHandoffStarted {
                                                ended,
                                                next_generation,
                                                next_path: next_clone,
                                                next_resolved_path: resolved_path,
                                                duration: duration2,
                                                start_position: actual_start2,
                                                sample_rate: sr2,
                                                channels: ch2,
                                                outgoing_counter,
                                                incoming_counter: cnt_next,
                                            },
                                        );
                                    });

                                    sink.append(handoff);
                                    *pending_gapless_path_thread.lock() = Some(path);
                                }
                            },
                            AudioCommand::SourceRenamed {
                                old_path,
                                old_resolved,
                                new_path,
                            } => {
                                let display = new_path.to_string_lossy().into_owned();
                                let renamed_generation = {
                                    let mut state = state_clone.lock();
                                    (state.current_file.as_deref() == Some(old_path.as_str())
                                        || state.resolved_file.as_ref() == Some(&old_resolved))
                                    .then(|| {
                                        state.current_file = Some(display.clone());
                                        state.resolved_file = Some(new_path);
                                        state.generation
                                    })
                                };
                                if let Some(generation) = renamed_generation {
                                    emit_playback_transition(
                                        &app_for_audio,
                                        generation,
                                        PlaybackTransition::SourceRenamed,
                                        Some(display),
                                        None,
                                        true,
                                    );
                                }
                            }
                            AudioCommand::GaplessHandoffStarted {
                                ended,
                                next_generation,
                                next_path,
                                next_resolved_path,
                                duration,
                                start_position,
                                sample_rate,
                                channels,
                                outgoing_counter,
                                incoming_counter,
                            } => {
                                let paused = {
                                    let mut state = state_clone.lock();
                                    let mut active_counter = active_emitted_for_audio.lock();
                                    // Seeks and output changes can replace the sink within the same generation.
                                    if !state.is_playing
                                        || state.generation != ended.generation
                                        || !Arc::ptr_eq(&active_counter, &outgoing_counter)
                                    {
                                        continue;
                                    }
                                    *active_counter = incoming_counter;
                                    state.current_file = Some(next_path.clone());
                                    state.resolved_file = Some(next_resolved_path);
                                    state.generation = next_generation;
                                    state.duration = duration;
                                    state.start_position = start_position;
                                    state.position_sample_rate = sample_rate;
                                    state.position_channels = channels;
                                    state.warned_near_end = false;
                                    state.is_paused
                                };
                                let _ = app_for_audio.emit("playback-ended", ended);
                                emit_playback_transition(
                                    &app_for_audio,
                                    next_generation,
                                    if paused {
                                        PlaybackTransition::Paused
                                    } else {
                                        PlaybackTransition::Playing
                                    },
                                    Some(next_path.clone()),
                                    None,
                                    true,
                                );
                                let mut pending = pending_gapless_path_thread.lock();
                                if pending.as_deref() == Some(next_path.as_str()) {
                                    *pending = None;
                                }
                            }
                            command @ (AudioCommand::SetOutputDevice(_)
                            | AudioCommand::RecoverOutput) => {
                                let recovering = matches!(command, AudioCommand::RecoverOutput);
                                if let AudioCommand::SetOutputDevice(device_id) = command {
                                    // Remember the choice even if it cannot open now; on-demand
                                    // reopening falls back to the system default when it still fails.
                                    preferred_device = device_id;
                                }
                                let preferred = preferred_device.as_deref();
                                match open_output_stream(preferred) {
                                    Ok(new_stream_bundle) => {
                                        let (active_path, position, was_paused, had_playback) = {
                                            let state = state_clone.lock();
                                            let emitted = {
                                                let counter =
                                                    active_emitted_for_audio.lock().clone();
                                                counter.load(Ordering::Relaxed)
                                            };
                                            (
                                                state
                                                    .current_file
                                                    .clone()
                                                    .zip(state.resolved_file.clone()),
                                                position_from_samples(&state, emitted),
                                                state.is_paused,
                                                state.is_playing,
                                            )
                                        };

                                        let replacement = if had_playback {
                                            active_path.as_ref().and_then(
                                                |(path, resolved_path)| {
                                                    let emitted_for_replacement =
                                                        Arc::new(AtomicU64::new(0));
                                                    let (source, duration, actual_start) =
                                                        match prepare_source(
                                                            resolved_path,
                                                            position,
                                                            &state_clone,
                                                            &emitted_for_replacement,
                                                        ) {
                                                            Ok(prepared) => prepared,
                                                            Err(error) => {
                                                                let (generation, _) =
                                                                    playback_identity(&state_clone);
                                                                emit_playback_error(
                                                                    &app_for_audio,
                                                                    path,
                                                                    generation,
                                                                    "deviceSwitch",
                                                                    error.clone(),
                                                                    true,
                                                                );
                                                                emit_playback_transition(
                                                            &app_for_audio,
                                                            generation,
                                                            PlaybackTransition::DeviceSwitchFailed,
                                                            Some(path.clone()),
                                                            Some(error),
                                                            true,
                                                        );
                                                                return None;
                                                            }
                                                        };
                                                    let current_generation =
                                                        state_clone.lock().generation;
                                                    play_with_source(
                                                        &new_stream_bundle.1,
                                                        source,
                                                        &state_clone,
                                                        &active_emitted_for_audio,
                                                        PlaybackStart {
                                                            file_path: path,
                                                            resolved_path,
                                                            duration,
                                                            start_secs: actual_start,
                                                            generation: current_generation,
                                                            initial_volume: None,
                                                            initially_paused: was_paused,
                                                        },
                                                    )
                                                },
                                            )
                                        } else {
                                            None
                                        };

                                        if had_playback && replacement.is_none() {
                                            if recovering {
                                                stop_after_failed_recovery(
                                                    &state_clone,
                                                    &pending_gapless_path_thread,
                                                    &active_emitted_for_audio,
                                                    &mut crossfade_state,
                                                    &mut current_sink,
                                                    &mut volume_ramp,
                                                    &mut stream_bundle,
                                                );
                                            }
                                            continue;
                                        }

                                        *pending_gapless_path_thread.lock() = None;
                                        if let Some(active) = crossfade_state.take() {
                                            active.outgoing_sink.stop();
                                        }
                                        if let Some(old_sink) = current_sink.take() {
                                            old_sink.stop();
                                        }
                                        if let Some(new_sink) = replacement {
                                            current_sink = Some(new_sink);
                                        } else {
                                            reset_active_counter(&active_emitted_for_audio);
                                        }
                                        volume_ramp = None;
                                        stream_bundle = Some(new_stream_bundle);
                                        output_watch.rebaseline_default(Instant::now());
                                    }
                                    Err(e) => {
                                        if recovering {
                                            stop_after_failed_recovery(
                                                &state_clone,
                                                &pending_gapless_path_thread,
                                                &active_emitted_for_audio,
                                                &mut crossfade_state,
                                                &mut current_sink,
                                                &mut volume_ramp,
                                                &mut stream_bundle,
                                            );
                                        }
                                        let (generation, current_file) =
                                            playback_identity(&state_clone);
                                        emit_playback_error(
                                            &app_for_audio,
                                            "",
                                            generation,
                                            "deviceSwitch",
                                            e.clone(),
                                            true,
                                        );
                                        emit_playback_transition(
                                            &app_for_audio,
                                            generation,
                                            PlaybackTransition::DeviceSwitchFailed,
                                            current_file,
                                            Some(e),
                                            true,
                                        );
                                    }
                                }
                            }
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        // Check if track ended.
                        if current_sink
                            .as_ref()
                            .map(|sink| sink.empty())
                            .unwrap_or(false)
                        {
                            if let Some(active) = crossfade_state.take() {
                                active.outgoing_sink.stop();
                            }
                            current_sink = None;
                            let mut ended_path = None;
                            let mut ended_generation = 0;
                            let mut should_emit_ended = false;
                            {
                                let mut state = state_clone.lock();
                                if state.is_playing {
                                    ended_path = state.current_file.clone();
                                    ended_generation = state.generation;
                                    state.start_position = state.duration;
                                    state.is_playing = false;
                                    state.is_paused = false;
                                    state.warned_near_end = false;
                                    should_emit_ended = true;
                                }
                            }
                            reset_active_counter(&active_emitted_for_audio);
                            if should_emit_ended {
                                let payload = PlaybackEndedPayload {
                                    path: ended_path,
                                    generation: ended_generation,
                                    seamless: false,
                                    next_generation: None,
                                    next_path: None,
                                };
                                let _ = app_for_audio.emit("playback-ended", payload);
                                let (_, ended_file) = playback_identity(&state_clone);
                                emit_playback_transition(
                                    &app_for_audio,
                                    ended_generation,
                                    PlaybackTransition::Ended,
                                    ended_file,
                                    None,
                                    true,
                                );
                            }
                        }

                        // A removed device stops pulling samples, and an open stream does not
                        // follow a new system default. Reopen output like a device switch,
                        // which resumes the current track at its position.
                        let now = Instant::now();
                        let expecting_progress = current_sink
                            .as_ref()
                            .is_some_and(|sink| !sink.is_paused() && !sink.empty())
                            && {
                                let state = state_clone.lock();
                                state.is_playing && !state.is_paused
                            };
                        let emitted = active_emitted_for_audio.lock().load(Ordering::Relaxed);
                        let stalled =
                            output_watch.observe_samples(emitted, expecting_progress, now);
                        if stream_bundle.is_some() != had_stream {
                            had_stream = stream_bundle.is_some();
                            if had_stream {
                                output_watch.rebaseline_default(now);
                            }
                        }
                        // macOS default streams already follow the system default, and ALSA's
                        // default name never changes, so only Windows polls.
                        let follows_default = cfg!(target_os = "windows")
                            && matches!(
                                preferred_device.as_deref(),
                                None | Some("") | Some("system")
                            );
                        let default_changed = follows_default
                            && had_stream
                            && output_watch.default_device_changed(now, default_output_device_name);
                        if stalled || default_changed {
                            eprintln!(
                                "Audio output {}; reopening the output stream",
                                if stalled {
                                    "stopped advancing"
                                } else {
                                    "default device changed"
                                }
                            );
                            let _ = loop_sender.send(AudioCommand::RecoverOutput);
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        audio_is_running.store(false, Ordering::Relaxed);
                        break;
                    }
                }

                if crossfade_state.is_some() {
                    apply_volume_ramp_step(&mut volume_ramp, &state_clone, None);
                    let target_volume = state_clone.lock().volume;
                    if let Some((generation, path)) = apply_crossfade_step(
                        &mut crossfade_state,
                        current_sink.as_ref(),
                        target_volume,
                        Instant::now(),
                    ) {
                        emit_playback_transition(
                            &app_for_audio,
                            generation,
                            PlaybackTransition::CrossfadeCompleted,
                            Some(path),
                            None,
                            true,
                        );
                    }
                } else {
                    apply_volume_ramp_step(&mut volume_ramp, &state_clone, current_sink.as_ref());
                }
            }
        });

        Self {
            command_sender: sender,
            playback_state,
            active_emitted_samples,
            next_generation: AtomicU64::new(0),
        }
    }

    fn allocate_generation(&self) -> u64 {
        next_playback_generation(&self.next_generation)
    }

    fn enqueue_source_start(
        &self,
        file_path: String,
        resolved_path: PathBuf,
        start_pos: Option<f64>,
        crossfade: Option<CrossfadeRequest>,
    ) -> Result<PendingSourceStart, PlaybackStartError> {
        let generation = self.allocate_generation();
        let (reply, pending) = tauri::async_runtime::channel(1);
        self.command_sender
            .send(AudioCommand::StartSource {
                file_path,
                resolved_path,
                start_pos,
                generation,
                crossfade,
                reply,
            })
            .map_err(|_| {
                PlaybackStartError::new(
                    PlaybackStartStage::Stream,
                    "The audio engine is no longer running",
                )
            })?;
        Ok(pending)
    }

    pub fn pause(&self) -> Result<(), String> {
        self.command_sender
            .send(AudioCommand::Pause)
            .map_err(|e| format!("Failed to send pause command: {}", e))
    }

    pub fn resume(&self) -> Result<(), String> {
        self.command_sender
            .send(AudioCommand::Resume)
            .map_err(|e| format!("Failed to send resume command: {}", e))
    }

    pub fn stop(&self) -> Result<u64, String> {
        let generation = self.allocate_generation();
        self.command_sender
            .send(AudioCommand::Stop { generation })
            .map_err(|e| format!("Failed to send stop command: {}", e))?;
        Ok(generation)
    }

    pub fn seek(
        &self,
        position_secs: f64,
        expected_file_path: Option<String>,
    ) -> Result<(), String> {
        self.command_sender
            .send(AudioCommand::Seek {
                position_secs,
                expected_file_path,
            })
            .map_err(|e| format!("Failed to send seek command: {}", e))
    }

    pub fn set_volume(&self, volume: f32) -> Result<(), String> {
        self.command_sender
            .send(AudioCommand::SetVolume(volume.clamp(0.0, 1.0)))
            .map_err(|e| format!("Failed to send volume command: {}", e))
    }

    pub fn set_volume_ramp(&self, from: f32, to: f32, duration_ms: u64) -> Result<(), String> {
        self.command_sender
            .send(AudioCommand::SetVolumeRamp {
                from: from.clamp(0.0, 1.0),
                to: to.clamp(0.0, 1.0),
                duration_ms: duration_ms.min(60_000),
            })
            .map_err(|e| format!("Failed to send volume ramp command: {}", e))
    }

    pub fn set_speed(&self, speed: f32) -> Result<(), String> {
        self.command_sender
            .send(AudioCommand::SetSpeed(speed.clamp(0.5, 2.0)))
            .map_err(|e| format!("Failed to send speed command: {}", e))
    }

    pub fn set_crossfade(&self, seconds: f32) -> Result<(), String> {
        self.command_sender
            .send(AudioCommand::SetCrossfade(seconds.clamp(0.0, 12.0)))
            .map_err(|e| format!("Failed to set crossfade: {}", e))
    }

    pub fn set_booster(&self, level: f32) -> Result<(), String> {
        self.command_sender
            .send(AudioCommand::SetBooster(level.clamp(1.0, 2.0)))
            .map_err(|e| format!("Failed to set booster: {}", e))
    }

    pub fn set_output_device(&self, device_id: Option<String>) -> Result<(), String> {
        self.command_sender
            .send(AudioCommand::SetOutputDevice(device_id))
            .map_err(|e| format!("Failed to set output device: {}", e))
    }

    fn preload_next(&self, file: Option<(String, PathBuf)>) -> Result<Option<u64>, String> {
        let source = file.map(|(path, resolved)| (path, resolved, self.allocate_generation()));
        let generation = source.as_ref().map(|(_, _, generation)| *generation);
        self.command_sender
            .send(AudioCommand::PreloadNext(source))
            .map_err(|e| format!("Failed to preload next track: {}", e))?;
        Ok(generation)
    }

    pub fn source_renamed(
        &self,
        old_path: String,
        old_resolved: PathBuf,
        new_path: PathBuf,
    ) -> Result<(), String> {
        self.command_sender
            .send(AudioCommand::SourceRenamed {
                old_path,
                old_resolved,
                new_path,
            })
            .map_err(|e| format!("Failed to update active playback source: {}", e))
    }

    pub fn get_position(&self) -> f64 {
        let state = self.playback_state.lock();
        if state.is_playing {
            let emitted = {
                let counter = self.active_emitted_samples.lock().clone();
                counter.load(Ordering::Relaxed)
            };
            position_from_samples(&state, emitted)
        } else {
            state.start_position
        }
    }

    pub fn get_duration(&self) -> f64 {
        self.playback_state.lock().duration
    }

    pub(crate) fn exit_position(&self) -> Option<(String, f64)> {
        let state = self.playback_state.try_lock()?;
        if !state.is_playing {
            return None;
        }
        let track_id = state.current_file.clone()?;
        let emitted = self
            .active_emitted_samples
            .try_lock()?
            .load(Ordering::Relaxed);
        let position = position_from_samples(&state, emitted);
        if !position.is_finite() {
            return None;
        }
        // Match the renderer's limit so a restored position remains playable near the end.
        let position = if state.duration > 0.0 {
            position.min((state.duration - 0.75).max(0.0))
        } else {
            position
        };
        Some((track_id, position.max(0.0)))
    }
}

fn next_playback_generation(counter: &AtomicU64) -> u64 {
    counter.fetch_add(1, Ordering::Relaxed) + 1
}

pub type SharedAudioManager = Arc<AudioManager>;

pub fn create_audio_manager(app: AppHandle) -> SharedAudioManager {
    Arc::new(AudioManager::new(app))
}

fn ensure_audio_file_allowed(
    file_path: &str,
    roots: &[std::path::PathBuf],
    action: &str,
) -> Result<PathBuf, String> {
    ensure_existing_path_allowed(Path::new(file_path), roots, action)
}

async fn await_source_start(mut pending: PendingSourceStart) -> SourceStartResult {
    pending.recv().await.unwrap_or_else(|| {
        Err(PlaybackStartError::new(
            PlaybackStartStage::Stream,
            "The audio engine stopped before playback could start",
        ))
    })
}

#[tauri::command]
pub async fn play_track(
    file_path: String,
    start_pos: Option<f64>,
    state: tauri::State<'_, SharedAudioManager>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<u64, PlaybackStartError> {
    let pending = submit_authorized_playback(
        roots_state.inner(),
        Path::new(&file_path),
        |error| PlaybackStartError::new(PlaybackStartStage::Preflight, error),
        |resolved| {
            state.enqueue_source_start(file_path.clone(), resolved.to_path_buf(), start_pos, None)
        },
    )?;
    await_source_start(pending).await?.ok_or_else(|| {
        PlaybackStartError::new(PlaybackStartStage::Stream, "Playback did not start")
    })
}

#[tauri::command]
pub async fn crossfade_to_track(
    file_path: String,
    start_pos: Option<f64>,
    duration_secs: f32,
    expected_generation: u64,
    state: tauri::State<'_, SharedAudioManager>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> SourceStartResult {
    let roots = roots_state.inner().read().roots.clone();
    let resolved_path = ensure_audio_file_allowed(&file_path, &roots, "crossfade audio file")
        .map_err(|error| PlaybackStartError::new(PlaybackStartStage::Preflight, error))?;
    let duration_ms = (duration_secs.clamp(0.0, 12.0) * 1000.0).round() as u64;
    let pending = state.enqueue_source_start(
        file_path,
        resolved_path,
        start_pos,
        Some(CrossfadeRequest {
            duration: Duration::from_millis(duration_ms),
            expected_generation,
        }),
    )?;
    await_source_start(pending).await
}

#[tauri::command]
pub fn pause_playback(state: tauri::State<'_, SharedAudioManager>) -> Result<(), String> {
    state.pause()
}

#[tauri::command]
pub fn resume_playback(state: tauri::State<'_, SharedAudioManager>) -> Result<(), String> {
    state.resume()
}

#[tauri::command]
pub fn stop_playback(state: tauri::State<'_, SharedAudioManager>) -> Result<u64, String> {
    state.stop()
}

#[tauri::command]
pub fn seek_playback(
    position_secs: f64,
    expected_file_path: Option<String>,
    state: tauri::State<'_, SharedAudioManager>,
) -> Result<(), String> {
    state.seek(position_secs, expected_file_path)
}

#[tauri::command]
pub fn get_playback_position(state: tauri::State<'_, SharedAudioManager>) -> f64 {
    state.get_position()
}

#[tauri::command]
pub fn get_duration(state: tauri::State<'_, SharedAudioManager>) -> f64 {
    state.get_duration()
}

#[tauri::command]
pub fn set_volume(volume: f32, state: tauri::State<'_, SharedAudioManager>) -> Result<(), String> {
    state.set_volume(volume)
}

#[tauri::command]
pub fn set_volume_ramp(
    from: f32,
    to: f32,
    duration_ms: u64,
    state: tauri::State<'_, SharedAudioManager>,
) -> Result<(), String> {
    state.set_volume_ramp(from, to, duration_ms)
}

#[tauri::command]
pub fn set_playback_speed(
    speed: f32,
    state: tauri::State<'_, SharedAudioManager>,
) -> Result<(), String> {
    state.set_speed(speed)
}

#[tauri::command]
pub fn set_crossfade_duration(
    seconds: f32,
    state: tauri::State<'_, SharedAudioManager>,
) -> Result<(), String> {
    state.set_crossfade(seconds)
}

#[tauri::command]
pub fn set_audio_booster(
    level: f32,
    state: tauri::State<'_, SharedAudioManager>,
) -> Result<(), String> {
    state.set_booster(level)
}

/// Device enumeration can take hundreds of milliseconds, so it runs off the main thread. The
/// playback commands stay synchronous: they only queue a message for the audio thread, and their
/// order (play before pause) must be preserved.
#[tauri::command]
pub async fn list_audio_output_devices() -> Result<Vec<AudioOutputDeviceInfo>, String> {
    tauri::async_runtime::spawn_blocking(enumerate_output_devices)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn set_audio_output_device(
    device_id: String,
    state: tauri::State<'_, SharedAudioManager>,
) -> Result<(), String> {
    let normalized = if device_id.is_empty() || device_id == "system" {
        None
    } else {
        Some(device_id)
    };
    state.set_output_device(normalized)
}

#[tauri::command]
pub fn preload_next_track(
    file_path: Option<String>,
    state: tauri::State<'_, SharedAudioManager>,
    roots_state: tauri::State<'_, SharedLibraryRoots>,
) -> Result<Option<u64>, String> {
    let file = if let Some(path) = file_path {
        let roots = roots_state.inner().read().roots.clone();
        let resolved = ensure_audio_file_allowed(&path, &roots, "preload audio file")?;
        Some((path, resolved))
    } else {
        None
    };
    state.preload_next(file)
}

#[cfg(test)]
mod tests {
    use super::source::{validate_decoded_packet, MAX_DECODED_SAMPLES_PER_PACKET};
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn queued_seek_bursts_coalesce_without_crossing_another_command() {
        let (sender, receiver) = channel();
        let seek = |position_secs| AudioCommand::Seek {
            position_secs,
            expected_file_path: None,
        };
        sender.send(seek(12.0)).unwrap();
        sender.send(seek(24.0)).unwrap();
        sender.send(AudioCommand::Pause).unwrap();
        sender.send(seek(36.0)).unwrap();

        let (position, deferred) = coalesce_queued_seeks(0.0, None, &receiver);
        assert_eq!(position, 24.0);
        assert!(matches!(deferred, Some(AudioCommand::Pause)));
        assert!(matches!(
            receiver.try_recv(),
            Ok(AudioCommand::Seek {
                position_secs: 36.0,
                ..
            })
        ));
    }

    #[test]
    fn queued_seeks_keep_different_source_guards() {
        let (sender, receiver) = channel();
        sender
            .send(AudioCommand::Seek {
                position_secs: 12.0,
                expected_file_path: None,
            })
            .unwrap();
        let (position, deferred) =
            coalesce_queued_seeks(8.0, Some("/library/track.wav"), &receiver);
        assert_eq!(position, 8.0);
        assert!(matches!(
            deferred,
            Some(AudioCommand::Seek {
                position_secs: 12.0,
                expected_file_path: None
            })
        ));
    }

    fn temp_dir(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("tarab-audio-{}-{}", name, nonce));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn audio_file_validation_rejects_paths_outside_library_roots() {
        let allowed_root = temp_dir("allowed");
        let outside_root = temp_dir("outside");
        let outside_file = outside_root.join("outside.mp3");
        fs::write(&outside_file, b"not audio").expect("write outside file");
        let roots = vec![fs::canonicalize(&allowed_root).expect("canonical root")];

        let result =
            ensure_audio_file_allowed(&outside_file.to_string_lossy(), &roots, "play audio file");

        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .contains("outside configured library roots"));

        let _ = fs::remove_dir_all(allowed_root);
        let _ = fs::remove_dir_all(outside_root);
    }

    #[test]
    fn normalized_progress_is_clamped() {
        assert!(
            (normalized_progress(Duration::from_secs(0), Duration::from_secs(0)) - 1.0).abs()
                < 1e-6
        );
        assert!(
            (normalized_progress(Duration::from_millis(500), Duration::from_secs(2)) - 0.25).abs()
                < 1e-6
        );
        assert!(
            (normalized_progress(Duration::from_secs(3), Duration::from_secs(2)) - 1.0).abs()
                < 1e-6
        );
    }

    #[test]
    fn position_from_samples_accounts_for_rate_and_channels() {
        let state = PlaybackState {
            start_position: 5.0,
            position_sample_rate: 48_000,
            position_channels: 2,
            ..PlaybackState::default()
        };
        // 96_000 samples at 48k stereo = 1 second.
        let position = position_from_samples(&state, 96_000);
        assert!((position - 6.0).abs() < 1e-6);
    }

    #[test]
    fn near_end_event_keeps_crossfade_duration_at_non_default_speeds() {
        for (speed, before, at_threshold, media_remaining) in
            [(0.5, 96.75, 96.875, 3.125), (2.0, 87.0, 87.5, 12.5)]
        {
            let mut state = PlaybackState {
                duration: 100.0,
                crossfade_secs: 6.0,
                speed,
                ..PlaybackState::default()
            };

            assert!(
                take_near_end_event(&mut state, before).is_none(),
                "{speed}x"
            );
            let event = take_near_end_event(&mut state, at_threshold)
                .unwrap_or_else(|| panic!("missing near-end event at {speed}x"));
            assert_eq!(event.remaining, media_remaining);
        }
    }

    #[test]
    fn exit_position_keeps_a_paused_source_and_ignores_a_finished_one() {
        let (command_sender, _) = std::sync::mpsc::channel();
        let manager = AudioManager {
            command_sender,
            playback_state: Arc::new(Mutex::new(PlaybackState {
                current_file: Some("song.flac".to_string()),
                start_position: 5.0,
                duration: 30.0,
                position_sample_rate: 48_000,
                position_channels: 2,
                is_playing: true,
                is_paused: true,
                ..PlaybackState::default()
            })),
            active_emitted_samples: Arc::new(Mutex::new(Arc::new(AtomicU64::new(96_000)))),
            next_generation: AtomicU64::new(1),
        };
        assert_eq!(
            manager.exit_position(),
            Some(("song.flac".to_string(), 6.0))
        );

        {
            let mut state = manager.playback_state.lock();
            state.is_playing = false;
            state.start_position = state.duration;
        }
        assert_eq!(manager.exit_position(), None);
    }

    #[test]
    fn active_counter_swap_and_reset_work() {
        let slot = Arc::new(Mutex::new(Arc::new(AtomicU64::new(123))));
        reset_active_counter(&slot);
        assert_eq!(slot.lock().load(Ordering::Relaxed), 0);

        let replacement = Arc::new(AtomicU64::new(999));
        set_active_counter(&slot, Arc::clone(&replacement));
        assert_eq!(replacement.load(Ordering::Relaxed), 0);
        assert!(Arc::ptr_eq(&slot.lock(), &replacement));
    }

    #[test]
    fn playback_generations_are_monotonic() {
        let counter = AtomicU64::new(0);

        assert_eq!(next_playback_generation(&counter), 1);
        assert_eq!(next_playback_generation(&counter), 2);
        assert_eq!(next_playback_generation(&counter), 3);
    }

    #[test]
    fn decoded_packet_limits_reject_invalid_media_parameters() {
        assert_eq!(validate_decoded_packet(2, 1_024, 48_000), Some(2_048));
        assert_eq!(validate_decoded_packet(2, 1_024, 0), None);
        assert_eq!(validate_decoded_packet(0, 1_024, 48_000), None);
        assert_eq!(
            validate_decoded_packet(2, MAX_DECODED_SAMPLES_PER_PACKET, 48_000),
            None
        );
        assert_eq!(validate_decoded_packet(2, 1_024, 768_000), None);
    }
}
