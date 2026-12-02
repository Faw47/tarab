import { act, renderHook, waitFor } from '@testing-library/react';
import { StrictMode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { startPlayback } from '../../../lib/playback-actions';
import { dbGetTrackByPublicId } from '../../../lib/tauri-commands';
import { mapDbTrackToTrack } from '../../library/api';
import { useDeepLinkBridge } from '../useDeepLinkBridge';

const { getInitialMock, listenMock } = vi.hoisted(() => ({
  getInitialMock: vi.fn(async (): Promise<string[]> => []),
  listenMock: vi.fn(),
}));

let onLink: ((url: string) => void) | null = null;

vi.mock('../../../platform/deepLinks', () => ({
  deepLinks: {
    getInitial: getInitialMock,
    listen: listenMock,
  },
}));
vi.mock('../../../platform/logger', () => ({
  logger: { info: vi.fn(), warn: vi.fn(), error: vi.fn() },
}));
vi.mock('../../../lib/playback-actions', () => ({ startPlayback: vi.fn(async () => undefined) }));
vi.mock('../../../lib/tauri-commands', () => ({ dbGetTrackByPublicId: vi.fn() }));
vi.mock('../../../lib/report-error', () => ({ reportError: vi.fn() }));
vi.mock('../../library/api', () => ({ mapDbTrackToTrack: vi.fn() }));

describe('useDeepLinkBridge repeated opens (QA-13)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    onLink = null;
    getInitialMock.mockResolvedValue([]);
    listenMock.mockImplementation(async (handler: (url: string) => void) => {
      onLink = handler;
      return () => {
        if (onLink === handler) onLink = null;
      };
    });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it.each([
    'a'.repeat(64),
    `v2-${'a'.repeat(64)}`,
  ])('requires confirmation for %s', async (publicId) => {
    const track = {
      id: 'track-1',
      filePath: '/music/song.flac',
      title: 'Linked song',
      artist: 'Artist',
      album: 'Album',
      duration: 10,
      year: null,
      hasCoverArt: false,
      dateAdded: 1,
    };
    vi.mocked(dbGetTrackByPublicId).mockResolvedValue(
      {} as NonNullable<Awaited<ReturnType<typeof dbGetTrackByPublicId>>>,
    );
    vi.mocked(mapDbTrackToTrack).mockReturnValue(track);
    const onSearch = vi.fn();
    const { result } = renderHook(() => useDeepLinkBridge({ onSearch }));
    await waitFor(() => expect(onLink).not.toBeNull());

    act(() => onLink?.(`tarab://open/play?id=${publicId}`));
    await waitFor(() => expect(result.current?.message).toContain('Linked song'));
    expect(startPlayback).not.toHaveBeenCalled();
    act(() => result.current?.onCancel());
    expect(result.current).toBeNull();
    expect(startPlayback).not.toHaveBeenCalled();

    act(() => onLink?.(`tarab://open/play?id=${publicId}`));
    await waitFor(() => expect(result.current?.confirmLabel).toBe('Play'));
    await act(async () => result.current?.onConfirm());
    expect(startPlayback).toHaveBeenCalledExactlyOnceWith(track);
    expect(result.current).toBeNull();
  });

  it('accepts the same URL again later in the session', async () => {
    const onSearch = vi.fn();
    const now = vi.spyOn(Date, 'now').mockReturnValue(1000);
    renderHook(() => useDeepLinkBridge({ onSearch }));
    await waitFor(() => expect(onLink).not.toBeNull());

    const url = 'tarab://open/search?q=Fairuz';
    act(() => onLink?.(url));
    // Even a rapid second click is intentional after startup (unlike a mirrored initial event).
    now.mockReturnValue(1100);
    act(() => onLink?.(url));

    expect(onSearch).toHaveBeenCalledTimes(2);
    expect(onSearch).toHaveBeenNthCalledWith(1, 'Fairuz');
    expect(onSearch).toHaveBeenNthCalledWith(2, 'Fairuz');
  });

  it('handles each startup link once under Strict Mode', async () => {
    const onSearch = vi.fn();
    getInitialMock.mockResolvedValue(['tarab://open/search?q=Fairuz']);
    renderHook(() => useDeepLinkBridge({ onSearch }), { wrapper: StrictMode });

    await waitFor(() => expect(onSearch).toHaveBeenCalled());
    expect(onSearch).toHaveBeenCalledExactlyOnceWith('Fairuz');
  });

  it('keeps new links received while the startup links are loading', async () => {
    const startup = 'tarab://open/search?q=Fairuz';
    const onSearch = vi.fn();
    let finish: (urls: string[]) => void = () => {};
    getInitialMock.mockReturnValueOnce(
      new Promise<string[]>((resolve) => {
        finish = resolve;
      }),
    );
    renderHook(() => useDeepLinkBridge({ onSearch }));
    await waitFor(() => expect(getInitialMock).toHaveBeenCalled());

    act(() => {
      onLink?.(startup);
      onLink?.('tarab://open/search?q=Asmahan');
    });
    await act(async () => finish([startup]));

    expect(onSearch.mock.calls).toEqual([['Fairuz'], ['Asmahan']]);
  });

  it('deduplicates only one startup mirror, not every subsequent opening', async () => {
    const url = 'tarab://open/search?q=Fairuz';
    const onSearch = vi.fn();
    const now = vi.spyOn(Date, 'now').mockReturnValue(1000);
    getInitialMock.mockResolvedValue([url]);
    renderHook(() => useDeepLinkBridge({ onSearch }));
    await waitFor(() => expect(onLink).not.toBeNull());

    act(() => onLink?.(url)); // Native replay of getInitial()
    act(() => onLink?.(url)); // New user click immediately afterward
    expect(onSearch).toHaveBeenCalledTimes(2);

    now.mockReturnValue(3000);
    act(() => onLink?.(url));
    expect(onSearch).toHaveBeenCalledTimes(3);
  });

  it('suppresses only an immediate duplicate initial-link event', async () => {
    const url = 'tarab://open/search?q=Fairuz';
    const onSearch = vi.fn();
    const now = vi.spyOn(Date, 'now').mockReturnValue(1000);
    getInitialMock.mockResolvedValue([url]);
    renderHook(() => useDeepLinkBridge({ onSearch }));
    await waitFor(() => expect(onLink).not.toBeNull());

    act(() => onLink?.(url));
    expect(onSearch).toHaveBeenCalledTimes(1);

    now.mockReturnValue(3000);
    act(() => onLink?.(url));
    expect(onSearch).toHaveBeenCalledTimes(2);
  });
});
