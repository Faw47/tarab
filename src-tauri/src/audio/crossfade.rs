use rodio::Sink;
use std::time::{Duration, Instant};

pub(super) struct CrossfadeState {
    pub outgoing_sink: Sink,
    duration: Duration,
    generation: u64,
    incoming_path: String,
    elapsed: Duration,
    playing_since: Option<Instant>,
}

impl CrossfadeState {
    pub(super) fn new(
        outgoing_sink: Sink,
        duration: Duration,
        generation: u64,
        incoming_path: String,
        now: Instant,
    ) -> Self {
        Self {
            outgoing_sink,
            duration,
            generation,
            incoming_path,
            elapsed: Duration::ZERO,
            playing_since: Some(now),
        }
    }

    pub(super) fn pause(&mut self, now: Instant) {
        if let Some(playing_since) = self.playing_since.take() {
            self.elapsed += now.saturating_duration_since(playing_since);
        }
        self.outgoing_sink.pause();
    }

    pub(super) fn resume(&mut self, now: Instant) {
        self.playing_since.get_or_insert(now);
        self.outgoing_sink.play();
    }

    pub(super) fn is_paused(&self) -> bool {
        self.playing_since.is_none()
    }

    fn progress(&self, now: Instant) -> f32 {
        let elapsed = self.elapsed
            + self.playing_since.map_or(Duration::ZERO, |playing_since| {
                now.saturating_duration_since(playing_since)
            });
        normalized_progress(elapsed, self.duration)
    }
}

pub(super) fn normalized_progress(elapsed: Duration, duration: Duration) -> f32 {
    let duration_secs = duration.as_secs_f32();
    if duration_secs <= 0.0 {
        1.0
    } else {
        (elapsed.as_secs_f32() / duration_secs).clamp(0.0, 1.0)
    }
}

pub(super) fn apply_crossfade_step(
    crossfade: &mut Option<CrossfadeState>,
    incoming_sink: Option<&Sink>,
    target_volume: f32,
    now: Instant,
) -> Option<(u64, String)> {
    let active = crossfade.as_ref()?;
    let progress = active.progress(now);
    let finished = !active.is_paused() && (progress >= 1.0 || active.outgoing_sink.empty());
    let progress = if finished { 1.0 } else { progress };
    let target = target_volume.clamp(0.0, 1.0);
    let incoming_volume = (target * progress).clamp(0.0, 1.0);
    let outgoing_volume = (target * (1.0 - progress)).clamp(0.0, 1.0);

    if let Some(incoming) = incoming_sink {
        incoming.set_volume(incoming_volume);
    }
    active.outgoing_sink.set_volume(outgoing_volume);

    if !finished {
        return None;
    }
    let completed = crossfade.take()?;
    completed.outgoing_sink.stop();
    Some((completed.generation, completed.incoming_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pausing_freezes_crossfade_until_playback_resumes() {
        let (outgoing_sink, _outgoing_source) = Sink::new_idle();
        outgoing_sink.append(rodio::source::Zero::<f32>::new(1, 44_100));
        let (incoming_sink, _incoming_source) = Sink::new_idle();
        let start = Instant::now();
        let paused_at = start + Duration::from_millis(500);
        let resumed_at = start + Duration::from_secs(10);
        let mut active = Some(CrossfadeState::new(
            outgoing_sink,
            Duration::from_secs(2),
            42,
            "incoming.flac".to_string(),
            start,
        ));

        active.as_mut().unwrap().pause(paused_at);
        incoming_sink.pause();
        assert_eq!(
            apply_crossfade_step(&mut active, Some(&incoming_sink), 1.0, resumed_at),
            None
        );
        assert_eq!(incoming_sink.volume(), 0.25);
        assert_eq!(active.as_ref().unwrap().outgoing_sink.volume(), 0.75);

        active.as_mut().unwrap().resume(resumed_at);
        incoming_sink.play();
        assert_eq!(
            apply_crossfade_step(
                &mut active,
                Some(&incoming_sink),
                1.0,
                resumed_at + Duration::from_secs(1)
            ),
            None
        );
        assert_eq!(incoming_sink.volume(), 0.75);

        let finished_at = resumed_at + Duration::from_millis(1500);
        assert_eq!(
            apply_crossfade_step(&mut active, Some(&incoming_sink), 1.0, finished_at),
            Some((42, "incoming.flac".to_string()))
        );
        assert_eq!(incoming_sink.volume(), 1.0);
        assert!(active.is_none());
        assert_eq!(
            apply_crossfade_step(&mut active, Some(&incoming_sink), 1.0, finished_at),
            None
        );
    }

    #[test]
    fn exhausted_outgoing_track_promotes_the_incoming_track_at_full_volume() {
        let (outgoing_sink, _outgoing_source) = Sink::new_idle();
        let (incoming_sink, _incoming_source) = Sink::new_idle();
        let start = Instant::now();
        let mut active = Some(CrossfadeState::new(
            outgoing_sink,
            Duration::from_secs(2),
            42,
            "incoming.flac".to_string(),
            start,
        ));

        assert_eq!(
            apply_crossfade_step(&mut active, Some(&incoming_sink), 0.8, start),
            Some((42, "incoming.flac".to_string()))
        );
        assert_eq!(incoming_sink.volume(), 0.8);
        assert!(active.is_none());
    }
}
