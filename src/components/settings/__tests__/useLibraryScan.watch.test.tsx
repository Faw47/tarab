import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, renderHook } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { useSettingsStore } from '../../../store/settings-store';
import { collapseWatchScanTargets, resolveWatchScanTarget } from '../library-watch-targets';
import { useLibraryScan } from '../useLibraryScan';

const { listeners, scanLibraryMock, reconcileMock, batchMetadataMock, cancelScanMock } = vi.hoisted(
  () => ({
    listeners: new Map<string, (event: { payload: unknown }) => unknown>(),
    scanLibraryMock: vi.fn(),
    reconcileMock: vi.fn(),
    batchMetadataMock: vi.fn(),
    cancelScanMock: vi.fn(async (_scanId?: string) => undefined),
  }),
);

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (name: string, handler: (event: { payload: unknown }) => unknown) => {
    listeners.set(name, handler);
    return () => listeners.delete(name);
  }),
}));

vi.mock('../../../platform/tauri-zustand-storage', () => ({
  createTauriZustandStorage: () => ({
    getItem: async () => null,
    setItem: async () => undefined,
    removeItem: async () => undefined,
  }),
}));

vi.mock('../../../platform/notifications', () => ({
  notifications: { notifyScanComplete: vi.fn() },
}));

vi.mock('../../../lib/tauri-commands', () => ({
  cancelLibraryScan: cancelScanMock,
  dbReconcileFolderScan: reconcileMock,
  generateCoverArtHashes: vi.fn(async () => []),
  getBatchMetadata: batchMetadataMock,
  scanLibrary: scanLibraryMock,
  syncLyricsIndex: vi.fn(async () => 0),
  watchLibraryPaths: vi.fn(async () => undefined),
}));

const reconcileResult = (folderPath: string) => ({
  status: 'complete',
  folderPath,
  discoveredCount: 0,
  addedCount: 0,
  updatedCount: 0,
  unchangedCount: 0,
  missingCount: 0,
  preservedCount: 0,
  errors: [],
});

describe('library watch scan targets', () => {
  it('maps a changed file to its folder inside the library root', () => {
    expect(resolveWatchScanTarget('/music/Artist/Album/01.flac', ['/music'])).toEqual({
      root: '/music',
      target: '/music/Artist/Album',
    });
  });

  it('keeps a changed directory and never leaves the root', () => {
    expect(resolveWatchScanTarget('/music/Artist/New Album', ['/music'])).toEqual({
      root: '/music',
      target: '/music/Artist/New Album',
    });
    expect(resolveWatchScanTarget('/music/song.mp3', ['/music'])?.target).toBe('/music');
    expect(resolveWatchScanTarget('/elsewhere/song.mp3', ['/music'])).toBeNull();
  });

  it('collapses nested targets and falls back to the root when too many folders changed', () => {
    expect(collapseWatchScanTargets('/music', ['/music/A', '/music/A/Disc 1', '/music/B'])).toEqual(
      ['/music/A', '/music/B'],
    );
    const many = Array.from({ length: 40 }, (_, index) => `/music/Album ${index}`);
    expect(collapseWatchScanTargets('/music', many)).toEqual(['/music']);
  });
});

describe('useLibraryScan watcher', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    listeners.clear();
    scanLibraryMock.mockReset();
    reconcileMock.mockReset();
    batchMetadataMock.mockReset().mockResolvedValue([]);
    scanLibraryMock.mockResolvedValue({
      paths: [],
      traversalErrors: [],
      skippedErrorCount: 0,
      reconcileId: 'native-scan-id',
    });
    cancelScanMock.mockClear();
    reconcileMock.mockResolvedValue(reconcileResult('/music'));
    useSettingsStore.setState({ autoWatch: true, libraryFolders: ['/music'] });
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  function wrapper({ children }: { children: ReactNode }) {
    return <QueryClientProvider client={new QueryClient()}>{children}</QueryClientProvider>;
  }

  it('rescans only the folder that changed, not the whole library root', async () => {
    renderHook(() => useLibraryScan(), { wrapper });
    await act(async () => {
      await vi.runOnlyPendingTimersAsync();
    });

    await act(async () => {
      listeners.get('library-files-changed')?.({ payload: '/music/Artist/Album/01.flac' });
      await vi.advanceTimersByTimeAsync(1500);
    });

    expect(scanLibraryMock).toHaveBeenCalledTimes(1);
    expect(scanLibraryMock.mock.calls[0][0]).toBe('/music/Artist/Album');
  });

  it('sends every genre returned by the metadata reader when reconciling a scan', async () => {
    const path = '/music/song.flac';
    scanLibraryMock.mockResolvedValue({
      paths: [path],
      traversalErrors: [],
      skippedErrorCount: 0,
      reconcileId: 'native-scan-id',
    });
    batchMetadataMock.mockResolvedValue([
      {
        file_path: path,
        title: 'Song',
        artist: 'Artist',
        album_artist: null,
        album: 'Album',
        genres: ['Jazz', 'R&B/Soul'],
        year: null,
        track_number: null,
        disc_number: null,
        duration_secs: 180,
        has_cover_art: false,
        cover_art_hash: null,
        blurhash: null,
        file_format: 'FLAC',
        bitrate: null,
        sample_rate: null,
        file_size: null,
      },
    ]);
    const { result } = renderHook(() => useLibraryScan(), { wrapper });

    await act(async () => {
      await result.current.scanFolder('/music');
    });

    expect(reconcileMock).toHaveBeenCalledWith(
      expect.objectContaining({
        tracks: [expect.objectContaining({ filePath: path, genres: ['Jazz', 'R&B/Soul'] })],
      }),
    );
  });

  it('falls back to the library root when the changed folder cannot be scanned', async () => {
    scanLibraryMock.mockRejectedValueOnce(new Error('Folder does not exist'));
    renderHook(() => useLibraryScan(), { wrapper });
    await act(async () => {
      await vi.runOnlyPendingTimersAsync();
    });

    await act(async () => {
      listeners.get('library-file-removed')?.({ payload: '/music/Gone/01.flac' });
      await vi.advanceTimersByTimeAsync(5000);
    });

    expect(scanLibraryMock.mock.calls.map((call) => call[0])).toEqual(['/music/Gone', '/music']);
  });

  it('reconciles an incomplete watched scan with its native traversal identifier', async () => {
    scanLibraryMock.mockResolvedValue({
      paths: [],
      traversalErrors: [{ path: '/music/System Volume Information', message: 'Access is denied' }],
      skippedErrorCount: 0,
      reconcileId: 'native-incomplete-scan-id',
    });
    renderHook(() => useLibraryScan(), { wrapper });
    await act(async () => {
      await vi.runOnlyPendingTimersAsync();
    });

    await act(async () => {
      listeners.get('library-files-changed')?.({ payload: '/music/song.mp3' });
      await vi.advanceTimersByTimeAsync(1500);
    });

    expect(reconcileMock).toHaveBeenCalledWith({
      reconcileId: 'native-incomplete-scan-id',
      tracks: [],
      errors: [],
    });
  });

  it('cancels the active folder ID and skips reconciliation when traversal returns late', async () => {
    let resolveScan!: (value: { paths: string[]; reconcileId: string }) => void;
    scanLibraryMock.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveScan = resolve;
      }),
    );
    const { result } = renderHook(() => useLibraryScan(), { wrapper });

    await act(async () => {
      const scan = result.current.scanFolder('/music', { reportErrors: false });
      const options = scanLibraryMock.mock.calls[0][2];
      await result.current.cancelScan();
      expect(cancelScanMock).toHaveBeenCalledWith(options.scanId);
      resolveScan({ paths: [], reconcileId: 'cancelled-scan-id' });
      expect(await scan).toBe('partial');
    });

    expect(reconcileMock).not.toHaveBeenCalled();
    await act(async () => {
      expect(await result.current.scanFolder('/music')).toBe('success');
    });
    expect(reconcileMock).toHaveBeenCalledTimes(1);
  });

  it('continues to cancel an import traversal without a reconciliation session', async () => {
    const { result } = renderHook(() => useLibraryScan(), { wrapper });

    await act(async () => {
      await result.current.cancelScan();
    });

    expect(cancelScanMock).toHaveBeenCalledWith();
  });
});
