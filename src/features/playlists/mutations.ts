import { type QueryClient, useMutation, useQueryClient } from '@tanstack/react-query';
import type { BackendSmartPlaylistRule, PlaylistType } from '../../types';
import {
  addTracksToPlaylist,
  createPlaylist,
  deletePlaylist,
  relinkPlaylistTrack,
  removeMissingFromPlaylist,
  removeTracksFromPlaylist,
  reorderPlaylistTracks,
  setPlaylistPinned,
  syncPlaylist,
  updatePlaylist,
} from './api';
import { playlistKeys } from './queryKeys';

type TrackMutationVariables = { playlistId: string; trackIds: string[]; mutationId: string };

async function refreshPlaylist(queryClient: QueryClient, playlistId: string) {
  const queryKey = playlistKeys.detail(playlistId);
  // Mutation replies may arrive out of order or replay a cached native snapshot.
  await queryClient.cancelQueries({ queryKey });
  void queryClient.invalidateQueries({ queryKey: playlistKeys.lists() });
  await queryClient.invalidateQueries({ queryKey });
}

export function useCreatePlaylistMutation() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: (variables: {
      name: string;
      playlistType?: PlaylistType;
      smartRules?: BackendSmartPlaylistRule[];
      folderPath?: string;
    }) =>
      createPlaylist(
        variables.name,
        variables.playlistType,
        variables.smartRules,
        variables.folderPath,
      ),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: playlistKeys.lists() });
    },
  });
}

export function useUpdatePlaylistMutation() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: updatePlaylist,
    onSuccess: (_, { playlistId }) => refreshPlaylist(queryClient, playlistId),
  });
}

export function useDeletePlaylistMutation() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: deletePlaylist,
    onSuccess: (_, playlistId) => {
      queryClient.invalidateQueries({ queryKey: playlistKeys.lists() });
      queryClient.removeQueries({ queryKey: playlistKeys.detail(playlistId) });
    },
  });
}

export function usePinPlaylistMutation() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: ({ playlistId, isPinned }: { playlistId: string; isPinned: boolean }) =>
      setPlaylistPinned(playlistId, isPinned),
    onSuccess: (_, { playlistId }) => refreshPlaylist(queryClient, playlistId),
  });
}

export function useAddTracksMutation() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: ({ playlistId, trackIds, mutationId }: TrackMutationVariables) =>
      addTracksToPlaylist(playlistId, trackIds, mutationId),
    retry: 1,
    onSettled: (_, __, { playlistId }) => refreshPlaylist(queryClient, playlistId),
  });
}

export function useRemoveTracksMutation() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: ({ playlistId, trackIds, mutationId }: TrackMutationVariables) =>
      removeTracksFromPlaylist(playlistId, trackIds, mutationId),
    retry: 1,
    onSettled: (_, __, { playlistId }) => refreshPlaylist(queryClient, playlistId),
  });
}

export function useRelinkPlaylistTrackMutation() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: ({
      playlistId,
      oldTrackId,
      newTrackId,
    }: {
      playlistId: string;
      oldTrackId: string;
      newTrackId: string;
    }) => relinkPlaylistTrack(playlistId, oldTrackId, newTrackId),
    onSuccess: (_, { playlistId }) => refreshPlaylist(queryClient, playlistId),
  });
}

export function useReorderPlaylistTracksMutation() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: ({
      playlistId,
      expectedTrackIds,
      trackIds,
      mutationId,
    }: TrackMutationVariables & { expectedTrackIds: string[] }) =>
      reorderPlaylistTracks(playlistId, expectedTrackIds, trackIds, mutationId),
    retry: 1,
    onSettled: (_, __, { playlistId }) => refreshPlaylist(queryClient, playlistId),
  });
}

export function useSyncPlaylistMutation() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: syncPlaylist,
    onSuccess: (_, playlistId) => refreshPlaylist(queryClient, playlistId),
  });
}

export function useRemoveMissingTracksMutation() {
  const queryClient = useQueryClient();

  return useMutation({
    mutationFn: removeMissingFromPlaylist,
    onSuccess: (_, playlistId) => refreshPlaylist(queryClient, playlistId),
  });
}
