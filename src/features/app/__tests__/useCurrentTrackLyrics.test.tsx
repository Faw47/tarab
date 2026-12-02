import { act, renderHook, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { fixedStoreSet, getLyricsForTrack } from '../../../lib/tauri-commands';
import { createTauriZustandStorage } from '../../../platform/tauri-zustand-storage';
import { usePlayerStore } from '../../../store/player-store';
import type { Track } from '../../../types';
import { useCurrentTrackLyrics } from '../useCurrentTrackLyrics';

vi.unmock('../../../platform/tauri-zustand-storage');
vi.mock('../../../lib/tauri-commands', () => ({
  fixedStoreSet: vi.fn(async () => {}),
  getLyricsForTrack: vi.fn(async () => null),
}));

const storage = createTauriZustandStorage('settings.json');
const track: Track = {
  id: 'track',
  artist: 'Artist',
  title: 'Title',
  album: 'Album',
  duration: 120,
  filePath: '/music/test.flac',
  dateAdded: 0,
  hasCoverArt: false,
  year: null,
};

const holdNextSettingsWrite = () => {
  let finish = () => {};
  const pending = new Promise<void>((resolve) => {
    finish = resolve;
  });
  vi.mocked(fixedStoreSet).mockReturnValueOnce(pending);
  return finish;
};

const saveOnlineLyrics = (autoLyrics: boolean) =>
  storage.setItem('tarab-settings', JSON.stringify({ version: 7, state: { autoLyrics } }));

afterEach(() => {
  usePlayerStore.setState({ currentTrack: null });
  vi.clearAllMocks();
});

it('waits for the saved opt-in before asking native code for online lyrics', async () => {
  usePlayerStore.setState({ currentTrack: track });
  const finish = holdNextSettingsWrite();
  const write = saveOnlineLyrics(true);
  renderHook(() => useCurrentTrackLyrics(true));

  try {
    await waitFor(() => expect(fixedStoreSet).toHaveBeenCalledTimes(1));
    expect(getLyricsForTrack).not.toHaveBeenCalled();
  } finally {
    await act(async () => {
      finish();
      await write;
    });
  }

  expect(getLyricsForTrack).toHaveBeenCalledWith(
    '/music/test.flac',
    true,
    'Artist',
    'Title',
    'Album',
    120,
  );
});

it('saves a later opt-out after an earlier opt-in', async () => {
  const finish = holdNextSettingsWrite();
  const enabled = saveOnlineLyrics(true);
  const disabled = saveOnlineLyrics(false);

  try {
    await waitFor(() => expect(fixedStoreSet).toHaveBeenCalled());
    expect(fixedStoreSet).toHaveBeenCalledTimes(1);
  } finally {
    finish();
    await Promise.all([enabled, disabled]);
  }

  expect(fixedStoreSet).toHaveBeenLastCalledWith('settings', 'tarab-settings', {
    version: 7,
    state: { autoLyrics: false },
  });
});
