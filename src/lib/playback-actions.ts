import { match } from 'ts-pattern';
import {
  type PreloadedGaplessEntry,
  resolveGaplessHandoffIndex,
} from '../features/app/gapless-handoff';
import {
  getActivePlaybackGeneration,
  getPlaybackInterventionEpoch,
  notePlaybackIntervention,
  setActivePlaybackGeneration,
} from '../features/app/playback-generation';
import { usePlayerStore } from '../store/player-store';
import type { Track } from '../types';
import {
  crossfadeToTrack,
  pausePlayback,
  playTrack,
  preloadNextTrack,
  resumePlayback,
  seekPlayback,
  setAudioOutputDevice,
  stopPlayback,
} from './tauri-commands';

interface StartPlaybackOptions {
  queue?: Track[];
  queueIndex?: number;
  startPos?: number;
  shuffleEnabled?: boolean;
}

let transportQueue = Promise.resolve();
let sourceRequest = 0;

function enqueueTransport<T>(operation: () => Promise<T>): Promise<T> {
  const result = transportQueue.then(operation);
  transportQueue = result.then(
    () => undefined,
    () => undefined,
  );
  return result;
}

function enqueueCurrentRequest<T>(
  operation: () => Promise<T>,
  keepAcceptedResult = false,
): Promise<T | null> {
  const request = sourceRequest;
  return enqueueTransport(async () => {
    if (request !== sourceRequest) return null;
    try {
      const result = await operation();
      return keepAcceptedResult || request === sourceRequest ? result : null;
    } catch (error) {
      if (request === sourceRequest) throw error;
      return null;
    }
  });
}

function beginSourceRequest(): void {
  sourceRequest += 1;
  notePlaybackIntervention();
}

function enqueueForActiveSource<T>(
  operation: () => Promise<T>,
  keepAcceptedResult = false,
): Promise<T | null> {
  const epoch = getPlaybackInterventionEpoch();
  const generation = getActivePlaybackGeneration();
  const { queueVersion } = usePlayerStore.getState();
  return enqueueCurrentRequest(async () => {
    const player = usePlayerStore.getState();
    if (
      epoch !== getPlaybackInterventionEpoch() ||
      generation !== getActivePlaybackGeneration() ||
      queueVersion !== player.queueVersion ||
      player.stopAfterCurrent
    ) {
      return null;
    }
    return operation();
  }, keepAcceptedResult);
}

export const waitForPlaybackTransport = (): Promise<void> => transportQueue;

async function startTrack(track: Track, options?: StartPlaybackOptions): Promise<void> {
  const startPos = options?.startPos;
  setActivePlaybackGeneration(await playTrack(track.filePath, startPos));

  const state = usePlayerStore.getState();
  if (options?.queue) {
    state.setQueue(options.queue);
  }
  if (typeof options?.queueIndex === 'number') {
    state.setQueueIndex(options.queueIndex);
  }
  state.setCurrentTrack(track);
  state.setDuration(track.duration);
  state.setCurrentTime(Math.max(0, startPos ?? 0));
  state.setIsPlaying(true);
  state.setHasActivePlayback(true);
  if (typeof options?.shuffleEnabled === 'boolean') {
    state.setShuffleEnabled(options.shuffleEnabled);
  }
}

export const startPlayback = async (
  track: Track,
  options?: StartPlaybackOptions,
): Promise<void> => {
  beginSourceRequest();
  await enqueueCurrentRequest(() => startTrack(track, options));
};

async function pauseActiveTrack(): Promise<void> {
  await pausePlayback();
  usePlayerStore.getState().setIsPlaying(false);
}

async function resumeActiveTrack(): Promise<void> {
  const state = usePlayerStore.getState();
  const currentTrack = state.currentTrack;
  if (!currentTrack) return;

  if (!state.hasActivePlayback) {
    const resumePos = state.getResumePositionForTrack(currentTrack.id);
    notePlaybackIntervention();
    await startTrack(currentTrack, { startPos: resumePos ?? undefined });
    return;
  }

  await resumePlayback();
  usePlayerStore.getState().setIsPlaying(true);
}

export const pauseCurrentPlayback = async (): Promise<void> => {
  await enqueueCurrentRequest(pauseActiveTrack);
};

export const resumeCurrentPlayback = async (): Promise<void> => {
  await enqueueCurrentRequest(resumeActiveTrack);
};

export const toggleCurrentPlayback = async (expectedFilePath?: string): Promise<void> => {
  await enqueueCurrentRequest(async () => {
    const { currentTrack, isPlaying } = usePlayerStore.getState();
    if (!currentTrack || (expectedFilePath && currentTrack.filePath !== expectedFilePath)) return;
    await (isPlaying ? pauseActiveTrack() : resumeActiveTrack());
  });
};

async function seekActiveTrack(positionSecs: number, expectedFilePath?: string): Promise<void> {
  const clamped = Math.max(0, positionSecs);
  if (expectedFilePath) {
    // The native source can change during a gapless handoff before the renderer sees it.
    await seekPlayback(clamped, expectedFilePath);
  } else {
    await seekPlayback(clamped);
    usePlayerStore.getState().setCurrentTime(clamped);
  }
}

export const seekToPosition = async (
  positionSecs: number,
  expectedFilePath?: string,
): Promise<void> => {
  await enqueueCurrentRequest(async () => {
    if (expectedFilePath && usePlayerStore.getState().currentTrack?.filePath !== expectedFilePath) {
      return;
    }
    await seekActiveTrack(positionSecs, expectedFilePath);
  });
};

export const stopCurrentPlayback = async (): Promise<void> => {
  beginSourceRequest();
  await enqueueCurrentRequest(async () => {
    setActivePlaybackGeneration(await stopPlayback());
    const state = usePlayerStore.getState();
    state.setIsPlaying(false);
    state.setHasActivePlayback(false);
  });
};

export const crossfadeToSource = (
  selection: PreloadedGaplessEntry,
  durationSecs: number,
  startPos?: number,
): Promise<number | null> =>
  enqueueForActiveSource(async () => {
    const generation = await crossfadeToTrack(
      selection.track.filePath,
      durationSecs,
      getActivePlaybackGeneration(),
      startPos,
    );
    if (generation === null || generation <= getActivePlaybackGeneration()) return null;
    setActivePlaybackGeneration(generation);
    activateQueuedSource(selection, false);
    if (startPos !== undefined) usePlayerStore.getState().setCurrentTime(Math.max(0, startPos));
    return generation;
  }, true);

export const preloadGaplessSource = (filePath: string | null): Promise<number | null> =>
  enqueueForActiveSource(() => preloadNextTrack(filePath), true);

// Seek and device switches apply to whichever source is current, including one a crossfade
// just started, so they do not invalidate a pending crossfade.
export const switchAudioOutputDevice = (deviceId: string): Promise<void> =>
  enqueueTransport(() => setAudioOutputDevice(deviceId));

export const startEditorPreview = (track: Track): Promise<void> => startPlayback(track);

type AdjacentOptions = { automatic?: boolean; entry?: PreloadedGaplessEntry };

function activateQueuedSource(selection: PreloadedGaplessEntry, backward: boolean): Track {
  // The queue may have been edited while native playback was being requested.
  const state = usePlayerStore.getState();
  const index = resolveGaplessHandoffIndex(state.queue, selection, selection.track.filePath);
  const active = state.activateTrackAtIndex(index, { backward }) ?? selection.track;
  if (index < 0) {
    state.setCurrentTrack(active);
    state.setCurrentTime(0);
  }
  state.setDuration(active.duration);
  state.setIsPlaying(true);
  state.setHasActivePlayback(true);
  return active;
}

const activateAdjacentTrack = async (
  selection: PreloadedGaplessEntry,
  backward: boolean,
): Promise<Track> => {
  notePlaybackIntervention();
  setActivePlaybackGeneration(await playTrack(selection.track.filePath));
  return activateQueuedSource(selection, backward);
};

/**
 * Plays the previous or next queue entry. A user-initiated Next moves on under Repeat One;
 * `automatic` (the queue advancing after a track ended) repeats the track instead. `entry` plays
 * that already previewed next entry, since a second shuffle preview picks a different one.
 */
const playAdjacentTrackOnce = async (
  direction: 'next' | 'previous',
  options?: AdjacentOptions,
): Promise<Track | null> => {
  const state = usePlayerStore.getState();

  if (direction === 'previous') {
    const previous = state.previewPrevious();
    if (!previous) return null;

    if (previous.restartCurrent) {
      if (state.hasActivePlayback) {
        await seekActiveTrack(0);
        return state.currentTrack ?? previous.track;
      }
      const track = state.currentTrack ?? previous.track;
      notePlaybackIntervention();
      await startTrack(track, { startPos: 0 });
      return track;
    }

    return activateAdjacentTrack(previous, true);
  }

  const next = options?.entry ?? state.previewNext({ ignoreRepeatOne: !options?.automatic });
  if (!next) return null;

  return activateAdjacentTrack(next, false);
};

export const playAdjacentTrack = (
  direction: 'next' | 'previous',
  options?: AdjacentOptions,
): Promise<Track | null> => {
  const operation = () => playAdjacentTrackOnce(direction, options);
  return options?.automatic ? enqueueForActiveSource(operation) : enqueueCurrentRequest(operation);
};

export const cyclePlaybackLoopMode = (): void => {
  const { loopMode, setLoopMode } = usePlayerStore.getState();
  const nextMode = match(loopMode)
    .with('off', () => 'all' as const)
    .with('all', () => 'one' as const)
    .with('one', () => 'off' as const)
    .exhaustive();

  setLoopMode(nextMode);
};

export const PlaybackCoordinator = Object.freeze({
  start: startPlayback,
  pause: pauseCurrentPlayback,
  resume: resumeCurrentPlayback,
  toggle: toggleCurrentPlayback,
  stop: stopCurrentPlayback,
  seek: seekToPosition,
  next: () => playAdjacentTrack('next'),
  previous: () => playAdjacentTrack('previous'),
  crossfadeTo: crossfadeToSource,
  preloadNext: preloadGaplessSource,
  switchOutputDevice: switchAudioOutputDevice,
  previewFile: startEditorPreview,
});
