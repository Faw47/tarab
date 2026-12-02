import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  getPlaybackInterventionEpoch,
  isCurrentPlaybackGeneration,
  resetPlaybackGenerationForTests,
} from '../../features/app/playback-generation';
import { usePlayerStore } from '../../store/player-store';
import type { Track } from '../../types';
import {
  crossfadeToSource,
  pauseCurrentPlayback,
  playAdjacentTrack,
  resumeCurrentPlayback,
  seekToPosition,
  startEditorPreview,
  startPlayback,
  stopCurrentPlayback,
  switchAudioOutputDevice,
  toggleCurrentPlayback,
} from '../playback-actions';

const { playTrackMock, stopPlaybackMock, pausePlaybackMock, seekPlaybackMock, resumePlaybackMock } =
  vi.hoisted(() => ({
    playTrackMock: vi.fn(async (_filePath: string, _startPos?: number): Promise<number> => 1),
    stopPlaybackMock: vi.fn(async (): Promise<number> => 2),
    pausePlaybackMock: vi.fn(async (): Promise<void> => undefined),
    seekPlaybackMock: vi.fn(async (_position: number): Promise<void> => undefined),
    resumePlaybackMock: vi.fn(async (): Promise<void> => undefined),
  }));

vi.mock('../tauri-commands', () => ({
  pausePlayback: pausePlaybackMock,
  playTrack: playTrackMock,
  resumePlayback: resumePlaybackMock,
  seekPlayback: seekPlaybackMock,
  stopPlayback: stopPlaybackMock,
  setAudioOutputDevice: vi.fn(async () => undefined),
  crossfadeToTrack: vi.fn(async () => 2),
}));

const initialPlayerState = usePlayerStore.getState();

const track = (id: string, overrides: Partial<Track> = {}): Track => ({
  id,
  title: id,
  artist: 'Artist',
  album: 'Album',
  year: 2024,
  duration: 180,
  filePath: `/music/${id}.mp3`,
  hasCoverArt: false,
  coverArtHash: null,
  dateAdded: 1,
  ...overrides,
});

describe('startPlayback', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    playTrackMock.mockReset();
    playTrackMock.mockResolvedValue(1);
    stopPlaybackMock.mockReset();
    stopPlaybackMock.mockResolvedValue(2);
    pausePlaybackMock.mockReset();
    pausePlaybackMock.mockResolvedValue(undefined);
    seekPlaybackMock.mockReset();
    seekPlaybackMock.mockResolvedValue(undefined);
    usePlayerStore.setState(initialPlayerState, true);
  });

  it('can replace the queue and explicitly disable shuffle for plain album play', async () => {
    usePlayerStore.setState({ shuffleEnabled: true, shuffleHistory: ['old-track'] });
    const queue = [
      track('first', { trackNumber: 1 }),
      track('second', { trackNumber: 2 }),
      track('third', { trackNumber: 3 }),
    ];

    await startPlayback(queue[0], { queue, queueIndex: 0, shuffleEnabled: false });

    const state = usePlayerStore.getState();
    expect(playTrackMock).toHaveBeenCalledWith('/music/first.mp3', undefined);
    expect(state.currentTrack?.id).toBe('first');
    expect(state.queue.map((item) => item.id)).toEqual(['first', 'second', 'third']);
    expect(state.queueIndex).toBe(0);
    expect(state.shuffleEnabled).toBe(false);
  });
});

describe('overlapping source requests', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    playTrackMock.mockReset();
    playTrackMock.mockResolvedValue(1);
    stopPlaybackMock.mockReset();
    stopPlaybackMock.mockResolvedValue(2);
    pausePlaybackMock.mockReset();
    pausePlaybackMock.mockResolvedValue(undefined);
    seekPlaybackMock.mockReset();
    seekPlaybackMock.mockResolvedValue(undefined);
    resumePlaybackMock.mockReset();
    resumePlaybackMock.mockResolvedValue(undefined);
    resetPlaybackGenerationForTests();
    usePlayerStore.setState(initialPlayerState, true);
  });

  it('sends Stop after an earlier Play reaches the native queue', async () => {
    let finishPlay: (generation: number) => void = () => undefined;
    playTrackMock.mockImplementationOnce(
      () =>
        new Promise<number>((resolve) => {
          finishPlay = resolve;
        }),
    );

    const play = startPlayback(track('first'));
    await Promise.resolve();
    const stop = stopCurrentPlayback();
    await Promise.resolve();
    const stopDispatchedEarly = stopPlaybackMock.mock.calls.length > 0;
    finishPlay(91);
    stopPlaybackMock.mockResolvedValueOnce(92);
    await Promise.all([play, stop]);

    expect(stopDispatchedEarly).toBe(false);
    expect(stopPlaybackMock).toHaveBeenCalledOnce();
    expect(usePlayerStore.getState().hasActivePlayback).toBe(false);
    expect(isCurrentPlaybackGeneration({ generation: 91 })).toBe(false);
    expect(isCurrentPlaybackGeneration({ generation: 92 })).toBe(true);
  });

  it('keeps the accepted source selected if its queued replacement fails', async () => {
    let finishPlay: (generation: number) => void = () => undefined;
    playTrackMock.mockImplementationOnce(
      () =>
        new Promise<number>((resolve) => {
          finishPlay = resolve;
        }),
    );
    playTrackMock.mockRejectedValueOnce(new Error('File not found'));

    const play = startPlayback(track('first'));
    await Promise.resolve();
    const replacement = expect(startPlayback(track('missing'))).rejects.toThrow('File not found');
    finishPlay(92);
    await Promise.all([play, replacement]);

    expect(usePlayerStore.getState().currentTrack?.id).toBe('first');
    expect(usePlayerStore.getState().isPlaying).toBe(true);
  });

  it('evaluates rapid toggles against the last applied transport state', async () => {
    usePlayerStore.setState({
      currentTrack: track('first'),
      hasActivePlayback: true,
      isPlaying: true,
    });

    await Promise.all([toggleCurrentPlayback(), toggleCurrentPlayback()]);

    expect(pausePlaybackMock).toHaveBeenCalledOnce();
    expect(resumePlaybackMock).toHaveBeenCalledOnce();
    expect(usePlayerStore.getState().isPlaying).toBe(true);
  });

  it('makes the editor track the active source and keeps the queue', async () => {
    const first = track('first');
    const preview = track('preview', { duration: 42 });
    usePlayerStore.getState().setQueue([first]);
    usePlayerStore.setState({ currentTrack: first, currentTime: 90, duration: first.duration });

    await startEditorPreview(preview);

    expect(playTrackMock).toHaveBeenCalledWith(preview.filePath, undefined);
    const state = usePlayerStore.getState();
    expect(state.currentTrack).toEqual(preview);
    expect(state.duration).toBe(42);
    expect(state.currentTime).toBe(0);
    expect(state.queue.map((item) => item.id)).toEqual(['first']);
  });

  it('plays the newer selection after a delayed earlier Play', async () => {
    let resolveOlder: (generation: number) => void = () => undefined;
    playTrackMock.mockImplementationOnce(
      () =>
        new Promise<number>((resolve) => {
          resolveOlder = resolve;
        }),
    );
    playTrackMock.mockResolvedValueOnce(91);

    const older = startPlayback(track('older'));
    await Promise.resolve();
    const newer = startPlayback(track('newer'));
    resolveOlder(90);
    await Promise.all([older, newer]);

    expect(usePlayerStore.getState().currentTrack?.id).toBe('newer');
    expect(usePlayerStore.getState().isPlaying).toBe(true);
  });

  it('commits the accepted source before dispatching its replacement', async () => {
    let finishOlder: (generation: number) => void = () => undefined;
    let finishNewer: (generation: number) => void = () => undefined;
    playTrackMock
      .mockImplementationOnce(
        () =>
          new Promise<number>((resolve) => {
            finishOlder = resolve;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise<number>((resolve) => {
            finishNewer = resolve;
          }),
      );

    const older = startPlayback(track('older'));
    await Promise.resolve();
    const newer = startPlayback(track('newer'));
    finishOlder(90);
    await older;
    const committedTrack = usePlayerStore.getState().currentTrack;
    finishNewer(91);
    await newer;

    expect(committedTrack?.id).toBe('older');
    expect(usePlayerStore.getState().currentTrack?.id).toBe('newer');
  });

  it('rechecks an intervention before reporting a settled command failure', async () => {
    let failOlder: (error: Error) => void = () => undefined;
    playTrackMock.mockImplementationOnce(
      () =>
        new Promise<number>((_resolve, reject) => {
          failOlder = reject;
        }),
    );

    const older = startPlayback(track('older'));
    await Promise.resolve();
    failOlder(new Error('Obsolete failure'));
    await Promise.resolve();
    await startPlayback(track('newer'));

    await expect(older).resolves.toBeUndefined();
    expect(usePlayerStore.getState().currentTrack?.id).toBe('newer');
  });

  it('does not overwrite a newer selected track when a Next request completes late', async () => {
    const queue = [track('first'), track('second'), track('third')];
    usePlayerStore.getState().setQueue(queue);
    usePlayerStore.getState().setQueueIndex(0);
    usePlayerStore.getState().setCurrentTrack(usePlayerStore.getState().queue[0]);

    let resolveNext: (generation: number) => void = () => undefined;
    playTrackMock.mockImplementationOnce(
      () =>
        new Promise<number>((resolve) => {
          resolveNext = resolve;
        }),
    );
    playTrackMock.mockResolvedValueOnce(93);

    const next = playAdjacentTrack('next');
    await Promise.resolve();
    const selected = startPlayback(track('new-selection'));
    resolveNext(92);
    await expect(next).resolves.toBeNull();
    await selected;

    expect(usePlayerStore.getState().currentTrack?.id).toBe('new-selection');
    expect(usePlayerStore.getState().queueIndex).toBe(1);
  });

  it.each([
    'stop',
    'play',
  ] as const)('cancels queued Next requests after a newer %s intervention', async (intervention) => {
    const queue = [track('first'), track('second'), track('third')];
    usePlayerStore.getState().setQueue(queue);
    usePlayerStore.getState().setQueueIndex(0);
    usePlayerStore.getState().setCurrentTrack(usePlayerStore.getState().queue[0]);

    let finishNext: (generation: number) => void = () => undefined;
    playTrackMock.mockImplementationOnce(
      () =>
        new Promise<number>((resolve) => {
          finishNext = resolve;
        }),
    );

    const first = playAdjacentTrack('next');
    const second = playAdjacentTrack('next');
    await Promise.resolve();
    const replacement =
      intervention === 'stop' ? stopCurrentPlayback() : startPlayback(track('new-selection'));
    finishNext(92);

    await expect(first).resolves.toBeNull();
    await expect(second).resolves.toBeNull();
    await replacement;
    expect(playTrackMock).toHaveBeenCalledTimes(intervention === 'stop' ? 1 : 2);
    expect(usePlayerStore.getState().currentTrack?.id).toBe(
      intervention === 'stop' ? 'second' : 'new-selection',
    );
    expect(usePlayerStore.getState().isPlaying).toBe(intervention === 'play');
    expect(usePlayerStore.getState().hasActivePlayback).toBe(intervention === 'play');
  });

  it('cancels an adjacent request superseded before its queued callback starts', async () => {
    usePlayerStore.getState().setQueue([track('first'), track('second')]);
    usePlayerStore.getState().setQueueIndex(0);
    usePlayerStore.getState().setCurrentTrack(usePlayerStore.getState().queue[0]);

    const next = playAdjacentTrack('next');
    await stopCurrentPlayback();

    await expect(next).resolves.toBeNull();
    expect(playTrackMock).not.toHaveBeenCalled();
    expect(usePlayerStore.getState().isPlaying).toBe(false);
  });

  it('does not reset a newer track when an editor preview finishes late', async () => {
    let finishPreview: (generation: number) => void = () => undefined;
    playTrackMock.mockImplementationOnce(
      () =>
        new Promise<number>((resolve) => {
          finishPreview = resolve;
        }),
    );

    const preview = startEditorPreview(track('preview'));
    await Promise.resolve();
    const newer = startPlayback(track('newer'));
    finishPreview(8);
    await Promise.all([preview, newer]);

    expect(usePlayerStore.getState().currentTrack?.id).toBe('newer');
    expect(usePlayerStore.getState().isPlaying).toBe(true);
  });

  it.each([
    'start',
    'next',
    'preview',
    'pause',
    'resume',
    'seek',
    'stop',
  ] as const)('ignores a late %s failure after newer playback succeeds', async (action) => {
    usePlayerStore.getState().setQueue([track('first'), track('second')]);
    usePlayerStore.getState().setQueueIndex(0);
    usePlayerStore.getState().setCurrentTrack(usePlayerStore.getState().queue[0]);
    usePlayerStore.getState().setHasActivePlayback(true);

    let failOlder: (error: Error) => void = () => undefined;
    const pending = new Promise<never>((_resolve, reject) => {
      failOlder = reject;
    });
    const operations = {
      start: () => startPlayback(track('older')),
      next: () => playAdjacentTrack('next'),
      preview: () => startEditorPreview(track('preview')),
      pause: pauseCurrentPlayback,
      resume: resumeCurrentPlayback,
      seek: () => seekToPosition(75),
      stop: stopCurrentPlayback,
    };
    if (action === 'pause') pausePlaybackMock.mockReturnValueOnce(pending);
    else if (action === 'resume') resumePlaybackMock.mockReturnValueOnce(pending);
    else if (action === 'seek') seekPlaybackMock.mockReturnValueOnce(pending);
    else if (action === 'stop') stopPlaybackMock.mockReturnValueOnce(pending);
    else playTrackMock.mockReturnValueOnce(pending);

    const older = operations[action]();
    await Promise.resolve();
    const newer = startPlayback(track('newer'));
    failOlder(new Error('Superseded decoder/device failure'));

    await expect(older).resolves.not.toThrow();
    await newer;
    expect(usePlayerStore.getState().currentTrack?.id).toBe('newer');
    expect(usePlayerStore.getState().isPlaying).toBe(true);
    expect(usePlayerStore.getState().currentTime).toBe(0);
  });

  it('still reports a current playback failure to its caller', async () => {
    playTrackMock.mockRejectedValueOnce(new Error('File not found'));

    await expect(startPlayback(track('missing'))).rejects.toThrow('File not found');
    expect(usePlayerStore.getState().isPlaying).toBe(false);
  });

  it('does not commit a stale seek position after selecting another track', async () => {
    let finishSeek: () => void = () => undefined;
    seekPlaybackMock.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          finishSeek = resolve;
        }),
    );

    const seek = seekToPosition(75);
    await Promise.resolve();
    const newer = startPlayback(track('newer'));
    finishSeek();
    await Promise.all([seek, newer]);

    expect(usePlayerStore.getState().currentTime).toBe(0);
  });

  it('does not pause a newer source when a previous pause resolves late', async () => {
    let finishPause: () => void = () => undefined;
    pausePlaybackMock.mockImplementationOnce(
      () =>
        new Promise<void>((resolve) => {
          finishPause = resolve;
        }),
    );

    const pause = pauseCurrentPlayback();
    await Promise.resolve();
    const newer = startPlayback(track('newer'));
    finishPause();
    await Promise.all([pause, newer]);

    expect(usePlayerStore.getState().isPlaying).toBe(true);
  });

  it('does not mark newer playback stopped when an older stop completes late', async () => {
    let finishStop: (generation: number) => void = () => undefined;
    stopPlaybackMock.mockImplementationOnce(
      () =>
        new Promise<number>((resolve) => {
          finishStop = resolve;
        }),
    );

    const oldStop = stopCurrentPlayback();
    await Promise.resolve();
    const newer = startPlayback(track('newer'));
    finishStop(2);
    await Promise.all([oldStop, newer]);

    expect(usePlayerStore.getState().currentTrack?.id).toBe('newer');
    expect(usePlayerStore.getState().isPlaying).toBe(true);
    expect(usePlayerStore.getState().hasActivePlayback).toBe(true);
  });
});

describe('playback interventions', () => {
  it('commits an acknowledged crossfade before a queued Next selects its track', async () => {
    resetPlaybackGenerationForTests();
    const queue = [track('first'), track('second'), track('third')];
    usePlayerStore.setState(initialPlayerState, true);
    usePlayerStore.getState().setQueue(queue);
    usePlayerStore.getState().activateTrackAtIndex(0);
    playTrackMock.mockClear();
    playTrackMock.mockResolvedValueOnce(3);

    const fade = crossfadeToSource({ track: queue[1], index: 1 }, 4);
    const next = playAdjacentTrack('next');
    await Promise.all([fade, next]);

    expect(playTrackMock).toHaveBeenCalledWith('/music/third.mp3');
    expect(usePlayerStore.getState().currentTrack?.id).toBe('third');
  });

  it('marks commands that replace or stop the source, not seeks, device switches or crossfades', async () => {
    const before = getPlaybackInterventionEpoch();
    await startPlayback(track('first'));
    await stopCurrentPlayback();
    expect(getPlaybackInterventionEpoch()).toBe(before + 2);

    // These apply to the incoming source of a crossfade the backend already started.
    await seekToPosition(30);
    await switchAudioOutputDevice('Speakers');
    await crossfadeToSource({ track: track('next'), index: -1 }, 4);
    expect(getPlaybackInterventionEpoch()).toBe(before + 2);
  });
});

describe('adjacent track transitions (PB-28)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    playTrackMock.mockReset();
    playTrackMock.mockResolvedValue(1);
    stopPlaybackMock.mockReset();
    stopPlaybackMock.mockResolvedValue(2);
    pausePlaybackMock.mockReset();
    pausePlaybackMock.mockResolvedValue(undefined);
    seekPlaybackMock.mockReset();
    seekPlaybackMock.mockResolvedValue(undefined);
    usePlayerStore.setState(initialPlayerState, true);

    const queue = [track('first'), track('second'), track('third')];
    usePlayerStore.getState().setQueue(queue);
    usePlayerStore.getState().setQueueIndex(0);
    usePlayerStore.getState().setCurrentTrack(usePlayerStore.getState().queue[0]);
  });

  it('advances twice when Next is pressed before the first track finishes loading', async () => {
    let finishFirst: () => void = () => undefined;
    playTrackMock.mockImplementationOnce(
      () =>
        new Promise<number>((resolve) => {
          finishFirst = () => resolve(2);
        }),
    );

    const first = playAdjacentTrack('next');
    const second = playAdjacentTrack('next');
    await Promise.resolve();

    expect(playTrackMock).toHaveBeenCalledTimes(1);
    expect(playTrackMock).toHaveBeenCalledWith('/music/second.mp3');
    expect(usePlayerStore.getState().queueIndex).toBe(0);

    finishFirst();
    await Promise.all([first, second]);

    expect(playTrackMock.mock.calls.map(([path]) => path)).toEqual([
      '/music/second.mp3',
      '/music/third.mp3',
    ]);
    expect(usePlayerStore.getState().queueIndex).toBe(2);
    expect(usePlayerStore.getState().currentTrack?.id).toBe('third');
  });

  it('still processes the next request after an adjacent playback failure', async () => {
    playTrackMock.mockRejectedValueOnce(new Error('decoder unavailable'));

    const first = playAdjacentTrack('next');
    const second = playAdjacentTrack('next');

    await expect(first).rejects.toThrow('decoder unavailable');
    await expect(second).resolves.toMatchObject({ id: 'second' });
    expect(playTrackMock).toHaveBeenCalledTimes(2);
    expect(usePlayerStore.getState().queueIndex).toBe(1);
  });

  it('accepts a new Next after Stop while canceling older queued requests', async () => {
    let finishFirst: (generation: number) => void = () => undefined;
    playTrackMock.mockImplementationOnce(
      () =>
        new Promise<number>((resolve) => {
          finishFirst = resolve;
        }),
    );

    const first = playAdjacentTrack('next');
    const staleQueued = playAdjacentTrack('next');
    await Promise.resolve();
    const stop = stopCurrentPlayback();
    finishFirst(2);
    await stop;
    const freshNext = playAdjacentTrack('next');

    await expect(first).resolves.toBeNull();
    await expect(staleQueued).resolves.toBeNull();
    await expect(freshNext).resolves.toMatchObject({ id: 'third' });
    expect(playTrackMock).toHaveBeenCalledTimes(2);
    expect(usePlayerStore.getState().currentTrack?.id).toBe('third');
    expect(usePlayerStore.getState().isPlaying).toBe(true);
  });
});
