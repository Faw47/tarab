import { useEffect, useRef } from 'react';
import { useTauriEvent } from '../../hooks/useTauriEvent';
import {
  crossfadeToSource,
  playAdjacentTrack,
  preloadGaplessSource,
  waitForPlaybackTransport,
} from '../../lib/playback-actions';
import { PlaybackStartError } from '../../lib/playback-start-error';
import { logError, reportError } from '../../lib/report-error';
import { dbUpdatePlayStats } from '../../lib/tauri-commands';
import { usePlayerStore } from '../../store/player-store';
import { useSettingsStore } from '../../store/settings-store';
import { invalidateLibraryForMutation } from '../library/mutations';
import { getLibraryQueryClient } from '../library/queryClientBridge';
import { type PreloadedGaplessEntry, resolveGaplessHandoffIndex } from './gapless-handoff';
import { parsePlaybackPositionPayload } from './playback-events';
import {
  getActivePlaybackGeneration,
  getPlaybackInterventionEpoch,
  isCurrentPlaybackGeneration,
  setActivePlaybackGeneration,
} from './playback-generation';

interface PlaybackErrorEventPayload {
  filePath: string;
  generation: number;
  stage: 'preflight' | 'decode' | 'seek' | 'stream' | 'deviceSwitch';
  message: string;
  recoverable: boolean;
}

interface PlaybackTransitionEventPayload {
  generation: number;
  state:
    | 'loading'
    | 'playing'
    | 'paused'
    | 'crossfadeStarted'
    | 'crossfadeCompleted'
    | 'ended'
    | 'deviceSwitchFailed'
    | 'sourceRenamed';
  filePath: string | null;
  message: string | null;
  recoverable: boolean;
}

interface PlaybackNearEndEventPayload {
  generation: number;
  remaining: number;
}

interface ParsedPlaybackEnded {
  path: string | null;
  seamless: boolean;
  generation: number | null;
  nextGeneration: number | null;
  nextPath: string | null;
}

const EMPTY_ENDED: ParsedPlaybackEnded = {
  path: null,
  seamless: false,
  generation: null,
  nextGeneration: null,
  nextPath: null,
};

function parsePlaybackEndedPayload(raw: unknown): ParsedPlaybackEnded {
  if (raw === null || raw === undefined) {
    return EMPTY_ENDED;
  }
  if (typeof raw === 'string') {
    return { ...EMPTY_ENDED, path: raw };
  }
  if (typeof raw === 'object' && raw !== null && 'path' in raw) {
    const o = raw as {
      path?: string | null;
      seamless?: boolean;
      generation?: number;
      nextGeneration?: number | null;
      nextPath?: string | null;
    };
    return {
      path: typeof o.path === 'string' ? o.path : (o.path ?? null),
      seamless: Boolean(o.seamless),
      generation: typeof o.generation === 'number' ? o.generation : null,
      nextGeneration: typeof o.nextGeneration === 'number' ? o.nextGeneration : null,
      nextPath: typeof o.nextPath === 'string' ? o.nextPath : null,
    };
  }
  return EMPTY_ENDED;
}

/** Most tracks skipped in a row when automatic queue advance hits unplayable files. */
const MAX_AUTO_SKIPS = 5;

/** The track the queue advanced to on its own, and how many unplayable tracks preceded it. */
interface AutoAdvance {
  generation: number;
  skipped: number;
}

const canAutoSkip = (skipped: number, queueLength: number): boolean =>
  skipped < Math.min(MAX_AUTO_SKIPS, Math.max(0, queueLength - 1));

const stopQueuePlayback = (): void => {
  const state = usePlayerStore.getState();
  state.setIsPlaying(false);
  state.setCurrentTime(0);
  state.setHasActivePlayback(false);
};

/**
 * Plays the next queue entry after a track ended. A track that cannot start (missing, corrupt or
 * unsupported) is skipped with a notice, up to MAX_AUTO_SKIPS in a row, unless the user changed
 * playback meanwhile.
 */
async function advanceQueueAutomatically(
  autoAdvanceRef: { current: AutoAdvance | null },
  skipped: number,
): Promise<void> {
  // After a skip, Repeat One must not retry the file that just failed.
  const next = usePlayerStore.getState().previewNext({ ignoreRepeatOne: skipped > 0 });
  if (!next) {
    autoAdvanceRef.current = null;
    stopQueuePlayback();
    return;
  }

  const epoch = getPlaybackInterventionEpoch();
  const generation = getActivePlaybackGeneration();
  const { queueVersion } = usePlayerStore.getState();
  try {
    const advanced = await playAdjacentTrack('next', { automatic: true, entry: next });
    if (advanced === null) {
      // A newer user action canceled the pending advance; do not register stale auto-play.
      autoAdvanceRef.current = null;
      const state = usePlayerStore.getState();
      if (
        generation === getActivePlaybackGeneration() &&
        epoch === getPlaybackInterventionEpoch()
      ) {
        if (state.stopAfterCurrent) {
          state.setStopAfterCurrent(false);
          stopQueuePlayback();
        } else if (queueVersion !== state.queueVersion) {
          await advanceQueueAutomatically(autoAdvanceRef, skipped);
        }
      }
      return;
    }
    autoAdvanceRef.current = { generation: getActivePlaybackGeneration(), skipped };
  } catch (error) {
    autoAdvanceRef.current = null;
    // playAdjacentTrack marks one intervention itself; any other means the user acted.
    const userActed = getPlaybackInterventionEpoch() !== epoch + 1;
    const state = usePlayerStore.getState();
    const fileFailed = error instanceof PlaybackStartError && error.stage !== 'stream';
    if (!userActed && fileFailed && canAutoSkip(skipped, state.queue.length)) {
      reportError(`Skipped "${next.track.title}" because it could not be played`, {
        source: 'app',
        error,
      });
      // Move past the failed entry so the next preview picks the track after it.
      state.activateTrackAtIndex(next.index);
      await advanceQueueAutomatically(autoAdvanceRef, skipped + 1);
      return;
    }
    reportError('Failed to play next track', { source: 'app', error });
    if (!userActed) {
      state.setIsPlaying(false);
      state.setHasActivePlayback(false);
    }
  }
}

export function usePlaybackLifecycle() {
  const isCrossfadingRef = useRef(false);
  const halfPlayRecordedForTrackIdRef = useRef<string | null>(null);
  const preloadedGaplessRef = useRef<PreloadedGaplessEntry | null>(null);
  const autoAdvanceRef = useRef<AutoAdvance | null>(null);

  useEffect(() => {
    return usePlayerStore.subscribe((state, prev) => {
      if (state.currentTrack?.id !== prev.currentTrack?.id) {
        halfPlayRecordedForTrackIdRef.current = null;
      }
    });
  }, []);

  useTauriEvent<unknown>(
    'playback-position',
    (event) => {
      const parsed = parsePlaybackPositionPayload(event.payload);
      if (!parsed) return;
      if (
        parsed.generation !== null &&
        !isCurrentPlaybackGeneration({ generation: parsed.generation })
      ) {
        return;
      }
      const pos = parsed.position;
      const { currentTrack, duration } = usePlayerStore.getState();
      if (!currentTrack || duration <= 0) {
        return;
      }
      if (halfPlayRecordedForTrackIdRef.current === currentTrack.id) {
        return;
      }
      if (pos < duration * 0.5) {
        return;
      }
      halfPlayRecordedForTrackIdRef.current = currentTrack.id;
      void dbUpdatePlayStats(currentTrack.id)
        .then(async () => {
          const queryClient = getLibraryQueryClient();
          if (!queryClient) return;
          await invalidateLibraryForMutation(queryClient, 'play-stats');
        })
        .catch((error) => logError('Failed to update play stats', { source: 'app', error }));
    },
    [],
    (error) => logError('Failed to setup playback position listener', { source: 'app', error }),
  );

  useTauriEvent<PlaybackNearEndEventPayload>(
    'playback-near-end',
    (event) => {
      void (async () => {
        if (event.payload.generation > getActivePlaybackGeneration()) {
          await waitForPlaybackTransport();
        }
        if (!isCurrentPlaybackGeneration(event.payload)) return;
        const { crossfadeSeconds, gapless } = useSettingsStore.getState();
        const { stopAfterCurrent } = usePlayerStore.getState();

        if (crossfadeSeconds <= 0) {
          if (gapless && !stopAfterCurrent && !isCrossfadingRef.current) {
            const playerState = usePlayerStore.getState();
            const next = playerState.previewNext();
            if (next) {
              const entry: PreloadedGaplessEntry = { track: next.track, index: next.index };
              preloadedGaplessRef.current = entry;
              void preloadGaplessSource(next.track.filePath)
                .then((generation) => {
                  if (generation === null && preloadedGaplessRef.current === entry) {
                    preloadedGaplessRef.current = null;
                  }
                })
                .catch((error) => {
                  if (preloadedGaplessRef.current === entry) {
                    preloadedGaplessRef.current = null;
                  }
                  logError('Failed to preload next track for gapless playback', {
                    source: 'app',
                    error,
                  });
                });
            }
          }
          return;
        }

        if (stopAfterCurrent || isCrossfadingRef.current) return;

        const playerState = usePlayerStore.getState();
        const next = playerState.previewNext();
        if (!next || !playerState.currentTrack) return;

        isCrossfadingRef.current = true;
        try {
          await crossfadeToSource(next, crossfadeSeconds);
        } catch (err) {
          reportError('Crossfade transition failed', { source: 'app', error: err });
        } finally {
          isCrossfadingRef.current = false;
        }
      })();
    },
    [],
    (error) => logError('Failed to setup near-end listener', { source: 'app', error }),
  );

  useTauriEvent<PlaybackTransitionEventPayload>(
    'playback-transition',
    (event) => {
      const payload = event.payload;
      if (!isCurrentPlaybackGeneration(payload)) return;
      if (payload.state === 'paused') {
        usePlayerStore.getState().setIsPlaying(false);
      } else if (payload.state === 'playing') {
        usePlayerStore.getState().setIsPlaying(true);
      }
    },
    [],
    (error) => logError('Failed to setup playback transition listener', { source: 'app', error }),
  );

  useTauriEvent<unknown>(
    'playback-ended',
    (event) => {
      void (async () => {
        const {
          path: endedPath,
          seamless,
          generation,
          nextGeneration,
          nextPath,
        } = parsePlaybackEndedPayload(event.payload);
        if (
          isCrossfadingRef.current ||
          (generation !== null && generation > getActivePlaybackGeneration())
        ) {
          await waitForPlaybackTransport();
        }
        if (generation !== null && generation !== getActivePlaybackGeneration()) return;

        const playerState = usePlayerStore.getState();
        const activeTrack = playerState.currentTrack;

        if (seamless) {
          if (endedPath && activeTrack && endedPath !== activeTrack.filePath) {
            return;
          }
          const preloaded = preloadedGaplessRef.current;
          preloadedGaplessRef.current = null;
          if (nextGeneration !== null) {
            setActivePlaybackGeneration(nextGeneration);
          }
          const index = resolveGaplessHandoffIndex(playerState.queue, preloaded, nextPath);
          const incoming =
            index >= 0
              ? playerState.activateTrackAtIndex(index)
              : preloaded && (nextPath === null || preloaded.track.filePath === nextPath)
                ? preloaded.track
                : null;
          if (index < 0 && incoming) {
            // The preloaded entry left the queue; still show what is actually playing.
            playerState.setCurrentTrack(incoming);
          }
          if (incoming) {
            playerState.setDuration(incoming.duration);
          }
          playerState.setCurrentTime(0);
          playerState.setHasActivePlayback(true);
          return;
        }

        if (endedPath && activeTrack && endedPath !== activeTrack.filePath) {
          return;
        }

        if (playerState.stopAfterCurrent) {
          playerState.setStopAfterCurrent(false);
          playerState.setIsPlaying(false);
          playerState.setCurrentTime(0);
          playerState.setHasActivePlayback(false);
          return;
        }

        if (playerState.previewNext()) {
          const epoch = getPlaybackInterventionEpoch();
          const activeGeneration = getActivePlaybackGeneration();
          if (!useSettingsStore.getState().gapless) {
            await new Promise((res) => setTimeout(res, 200));
          }
          if (
            epoch !== getPlaybackInterventionEpoch() ||
            activeGeneration !== getActivePlaybackGeneration()
          )
            return;
          await advanceQueueAutomatically(autoAdvanceRef, 0);
        } else {
          autoAdvanceRef.current = null;
          stopQueuePlayback();
        }
      })();
    },
    [],
    (error) => logError('Failed to setup playback-ended listener', { source: 'app', error }),
  );

  useTauriEvent<PlaybackErrorEventPayload>(
    'playback-error',
    (event) => {
      void (async () => {
        const payload = event.payload;
        if (payload.generation > getActivePlaybackGeneration()) {
          await waitForPlaybackTransport();
        }
        if (
          Number.isSafeInteger(payload.generation) &&
          payload.generation !== getActivePlaybackGeneration()
        ) {
          return;
        }
        const activeTrack = usePlayerStore.getState().currentTrack;
        if (payload.filePath && activeTrack && payload.filePath !== activeTrack.filePath) {
          return;
        }

        const detail = payload.filePath
          ? `${payload.message} (${payload.filePath})`
          : payload.message;

        // The recovery banner (full player and main shell) tells the user and offers actions.
        logError(`Playback failed during ${payload.stage}`, {
          source: 'audio-backend',
          detail,
        });

        const state = usePlayerStore.getState();
        state.setPlaybackError({
          generation: payload.generation,
          filePath: payload.filePath,
          stage: payload.stage,
          message: payload.message,
          recoverable: payload.recoverable,
        });
        state.setIsPlaying(false);
        state.setHasActivePlayback(false);

        // A file the queue reached on its own that fails to decode is skipped; device and
        // stream failures are not, since every following track would fail the same way.
        const autoAdvance = autoAdvanceRef.current;
        if (
          payload.stage === 'decode' &&
          autoAdvance?.generation === payload.generation &&
          canAutoSkip(autoAdvance.skipped, state.queue.length)
        ) {
          // Starting the next track clears the banner, so say what was skipped.
          reportError(
            `Skipped "${activeTrack?.title ?? 'a track'}" because it could not be played`,
            { source: 'app', detail },
          );
          await advanceQueueAutomatically(autoAdvanceRef, autoAdvance.skipped + 1);
        }
      })();
    },
    [],
    (error) => logError('Failed to setup playback-error listener', { source: 'app', error }),
  );
}
