import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { renderHook } from '@testing-library/react';
import type { PropsWithChildren } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  useAddTracksMutation,
  useRemoveTracksMutation,
  useReorderPlaylistTracksMutation,
} from './mutations';
import { playlistKeys } from './queryKeys';

const { invokeMock } = vi.hoisted(() => ({ invokeMock: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: invokeMock }));

const playlistId = 'playlist-1';
const mutationId = 'mutation-1';
const trackIds = ['b', 'a'];
const expectedTrackIds = ['a', 'b'];

function playlistDetail(ids: string[]) {
  return {
    id: playlistId,
    name: 'Playlist',
    playlistType: 'Manual',
    trackCount: ids.length,
    missingCount: 0,
    createdAt: 1,
    updatedAt: 2,
    trackIds: ids,
    entries: [],
  };
}

function createQueryContext() {
  const client = new QueryClient({ defaultOptions: { mutations: { retryDelay: 0 } } });
  return {
    client,
    wrapper: ({ children }: PropsWithChildren) => (
      <QueryClientProvider client={client}>{children}</QueryClientProvider>
    ),
  };
}

describe('playlist track mutations', () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it.each([
    ['add_tracks_to_playlist', useAddTracksMutation, {}],
    ['remove_tracks_from_playlist', useRemoveTracksMutation, {}],
    ['reorder_playlist_tracks', useReorderPlaylistTracksMutation, { expectedTrackIds }],
  ] as const)('retries %s with the same IPC payload', async (command, useMutation, extra) => {
    invokeMock.mockRejectedValueOnce(new Error('Reply was lost'));
    invokeMock.mockResolvedValueOnce(playlistDetail(trackIds));
    const { wrapper } = createQueryContext();
    const { result } = renderHook(() => useMutation().mutateAsync, { wrapper });

    await result.current({ playlistId, mutationId, trackIds, expectedTrackIds });

    expect(invokeMock.mock.calls).toEqual([
      [command, { playlistId, mutationId, trackIds, ...extra }],
      [command, { playlistId, mutationId, trackIds, ...extra }],
    ]);
  });

  it('stops retrying after a second failure and marks the displayed detail stale', async () => {
    const { client, wrapper } = createQueryContext();
    const key = playlistKeys.detail(playlistId);
    client.setQueryData(key, playlistDetail(expectedTrackIds));
    invokeMock.mockRejectedValue(new Error('IPC unavailable'));
    const { result } = renderHook(useReorderPlaylistTracksMutation, { wrapper });

    await expect(
      result.current.mutateAsync({ playlistId, mutationId, trackIds, expectedTrackIds }),
    ).rejects.toThrow('IPC unavailable');

    expect(invokeMock).toHaveBeenCalledTimes(2);
    expect(client.getQueryState(key)?.isInvalidated).toBe(true);
  });

  it('keeps newer cached detail when the native reply is an older snapshot', async () => {
    const { client, wrapper } = createQueryContext();
    const key = playlistKeys.detail(playlistId);
    client.setQueryData(key, playlistDetail(['a', 'b', 'c']));
    invokeMock.mockResolvedValueOnce(playlistDetail(['a', 'b']));
    const { result } = renderHook(useAddTracksMutation, { wrapper });
    const request = { playlistId, trackIds: ['b'], mutationId };

    await result.current.mutateAsync(request);

    expect(client.getQueryData(key)).toMatchObject({ trackIds: ['a', 'b', 'c'] });
    expect(client.getQueryState(key)?.isInvalidated).toBe(true);
  });
});
