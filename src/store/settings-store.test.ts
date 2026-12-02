import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { DEFAULT_SHORTCUTS, useSettingsStore } from './settings-store';

const { readStoredSettings } = vi.hoisted(() => ({
  readStoredSettings: vi.fn<() => Promise<string | null>>(async () => null),
}));

vi.mock('../platform/tauri-zustand-storage', () => ({
  createTauriZustandStorage: () => ({
    getItem: readStoredSettings,
    setItem: async () => undefined,
    removeItem: async () => undefined,
  }),
}));

describe('settings-store library folders', () => {
  beforeEach(() => {
    useSettingsStore.getState().setLibraryFolders([]);
  });

  it('normalizes separators and replaces watched child folders with a parent', () => {
    useSettingsStore.getState().addLibraryFolder('C:\\Music\\Jazz\\');

    expect(useSettingsStore.getState().libraryFolders).toEqual(['C:/Music/Jazz']);

    useSettingsStore.getState().addLibraryFolder('C:/Music');

    expect(useSettingsStore.getState().libraryFolders).toEqual(['C:/Music']);
  });

  it('deduplicates nested folders when setting the full source list', () => {
    useSettingsStore.getState().setLibraryFolders(['C:/Music/Jazz', 'D:/Albums', 'C:/Music']);

    expect(useSettingsStore.getState().libraryFolders).toEqual(['C:/Music', 'D:/Albums']);
  });

  it('removes normalized folder paths', () => {
    useSettingsStore.getState().setLibraryFolders(['C:/Music']);

    useSettingsStore.getState().removeLibraryFolder('C:\\Music\\');

    expect(useSettingsStore.getState().libraryFolders).toEqual([]);
  });
});
describe('settings-store shortcuts', () => {
  beforeEach(() => {
    useSettingsStore.setState({ shortcuts: { ...DEFAULT_SHORTCUTS } });
  });

  it('normalizes shortcut chord whitespace', () => {
    useSettingsStore.getState().setShortcut('playPause', ' Ctrl + Alt + Space ');

    expect(useSettingsStore.getState().shortcuts.playPause).toBe('Ctrl+Alt+Space');
  });

  it('falls back to defaults for blank shortcuts', () => {
    useSettingsStore.getState().setShortcut('next', '   ');

    expect(useSettingsStore.getState().shortcuts.next).toBe(DEFAULT_SHORTCUTS.next);
  });
});

describe('settings hydration', () => {
  afterEach(() => {
    readStoredSettings.mockReset();
    useSettingsStore.setState(useSettingsStore.getInitialState(), true);
  });

  it('keeps valid current-version fields and falls back for invalid fields', async () => {
    readStoredSettings.mockResolvedValueOnce(
      JSON.stringify({
        version: 7,
        state: {
          theme: 'neobrutalism',
          autoLyrics: 'true',
          crossfadeSeconds: 900,
          libraryFolders: ['C:\\Music\\Jazz', 'C:/Music'],
          shortcuts: { next: ' Ctrl + Alt + N ', previous: 42 },
          setTheme: 'invalid saved action',
        },
      }),
    );
    await useSettingsStore.persist.rehydrate();

    const state = useSettingsStore.getState();
    expect(state.theme).toBe('neobrutalism');
    expect(state.autoLyrics).toBe(false);
    expect(state.crossfadeSeconds).toBe(0);
    expect(state.libraryFolders).toEqual(['C:/Music']);
    expect(state.shortcuts).toEqual({ ...DEFAULT_SHORTCUTS, next: 'Ctrl+Alt+N' });
    expect(state.setTheme).toBeTypeOf('function');
  });

  it('requires a new lyrics opt-in for settings without a version', async () => {
    readStoredSettings.mockResolvedValueOnce(
      JSON.stringify({ state: { autoLyrics: true, lyricsEnabled: false } }),
    );
    await useSettingsStore.persist.rehydrate();

    expect(useSettingsStore.getState().autoLyrics).toBe(false);
    expect(useSettingsStore.getState().lyricsEnabled).toBe(false);
  });
});
