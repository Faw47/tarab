import { QueryClient } from '@tanstack/react-query';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { setLibraryQueryClient } from '../../features/library/queryClientBridge';
import { libraryKeys } from '../../features/library/queryKeys';
import { playlistKeys } from '../../features/playlists/queryKeys';
import type { Track, TrackMetadata } from '../../types';
import { dbUpsertTracks } from '../tauri-commands';
import { refreshTracksByFilePaths } from '../track-refresh';

const { getBatchMetadataMock } = vi.hoisted(() => ({ getBatchMetadataMock: vi.fn() }));

vi.mock('../tauri-commands', () => ({
  dbGetTracksByIds: vi.fn(async () => []),
  dbUpsertTracks: vi.fn(async () => undefined),
  generateCoverArtHashes: vi.fn(async () => []),
  getBatchMetadata: getBatchMetadataMock,
}));

vi.mock('../../platform/tauri-zustand-storage', () => ({
  createTauriZustandStorage: () => ({
    getItem: async () => null,
    setItem: async () => undefined,
    removeItem: async () => undefined,
  }),
}));

const track = (id: string, title: string): Track => ({
  id,
  title,
  artist: 'Artist',
  album: 'Album',
  year: null,
  duration: 100,
  filePath: id,
  hasCoverArt: false,
  dateAdded: 1,
});

describe('refreshTracksByFilePaths', () => {
  let client: QueryClient;

  beforeEach(() => {
    client = new QueryClient();
    setLibraryQueryClient(client);
  });

  it('updates sorted library lists and invalidates smart playlists after a tag edit', async () => {
    const edited = track('/music/a.flac', 'Old title');
    const other = track('/music/b.flac', 'Other');
    client.setQueryData(libraryKeys.tracks('dateAdded'), [edited, other]);
    client.setQueryData(libraryKeys.tracks('title'), [other, edited]);
    client.setQueryData(playlistKeys.detail('jazz'), { trackIds: [] });
    getBatchMetadataMock.mockResolvedValue([
      {
        file_path: edited.filePath,
        title: 'New title',
        artist: 'Artist',
        album: 'Album',
        genres: ['Jazz', 'R&B/Soul'],
        album_artist: null,
        year: null,
        track_number: null,
        disc_number: null,
        duration_secs: 100,
        has_cover_art: false,
        file_format: 'flac',
        bitrate: null,
        sample_rate: null,
        file_size: null,
      } satisfies TrackMetadata,
    ]);

    await refreshTracksByFilePaths([edited.filePath]);

    for (const sortBy of ['dateAdded', 'title'] as const) {
      const tracks = client.getQueryData<Track[]>(libraryKeys.tracks(sortBy));
      expect(tracks?.find((track) => track.id === edited.id)).toMatchObject({
        title: 'New title',
        genres: ['Jazz', 'R&B/Soul'],
      });
    }
    expect(dbUpsertTracks).toHaveBeenCalledWith([
      expect.objectContaining({ filePath: edited.filePath, genres: ['Jazz', 'R&B/Soul'] }),
    ]);
    expect(client.getQueryState(playlistKeys.detail('jazz'))?.isInvalidated).toBe(true);
    expect(client.getQueryData(libraryKeys.tracks())).toBeUndefined();
  });
});
