import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { ConfirmDialogProps } from '../../components/ui/ConfirmDialog';
import { useTauriEvent } from '../../hooks/useTauriEvent';
import { startPlayback } from '../../lib/playback-actions';
import { reportError } from '../../lib/report-error';
import {
  getTrackMetadata,
  type LaunchFileIntent,
  type LaunchFileIntentAction,
  listLaunchFileIntents,
  listLibraryGrants,
  resolveLaunchFileIntent,
} from '../../lib/tauri-commands';
import type { Track } from '../../types';

interface UseLaunchFileIntentsOptions {
  scanFolder: (folderPath: string) => Promise<unknown>;
  setLibraryFolders: (folders: string[]) => void;
}

const toTrack = (metadata: Awaited<ReturnType<typeof getTrackMetadata>>): Track => ({
  id: metadata.file_path,
  title: metadata.title,
  artist: metadata.artist,
  albumArtist: metadata.album_artist,
  album: metadata.album,
  genres: metadata.genres,
  year: metadata.year,
  trackNumber: metadata.track_number,
  discNumber: metadata.disc_number,
  duration: metadata.duration_secs,
  filePath: metadata.file_path,
  hasCoverArt: metadata.has_cover_art,
  fileFormat: metadata.file_format,
  bitrate: metadata.bitrate ?? undefined,
  sampleRate: metadata.sample_rate ?? undefined,
  fileSize: metadata.file_size ?? undefined,
  dateAdded: Date.now(),
  playCount: 0,
  lastPlayed: null,
  rating: null,
});

export function useLaunchFileIntents({
  scanFolder,
  setLibraryFolders,
}: UseLaunchFileIntentsOptions): ConfirmDialogProps | null {
  const [pending, setPending] = useState<LaunchFileIntent[]>([]);
  const [resolving, setResolving] = useState(false);
  const resolvingRef = useRef(false);
  const listRequest = useRef(0);
  const current = pending[0] ?? null;

  const refreshPending = useCallback(async () => {
    const request = ++listRequest.current;
    try {
      const intents = await listLaunchFileIntents();
      if (request !== listRequest.current) return;
      setPending((items) => {
        const remaining = new Map(intents.map((intent) => [intent.id, intent]));
        return [...items.filter((intent) => remaining.delete(intent.id)), ...remaining.values()];
      });
    } catch (error) {
      if (request === listRequest.current) {
        reportError('Failed to load file-open requests', { source: 'file-open', error });
      }
    }
  }, []);

  useEffect(() => {
    void refreshPending();
    return () => {
      listRequest.current += 1;
    };
  }, [refreshPending]);

  useTauriEvent(
    'launch-file-intent',
    () => void refreshPending(),
    [refreshPending],
    (error) => {
      reportError('Tarab cannot receive files opened from your file manager', {
        source: 'file-open',
        error,
      });
    },
  );

  const finish = useCallback(
    (id: string) => {
      setPending((items) => items.filter((item) => item.id !== id));
      void refreshPending();
    },
    [refreshPending],
  );

  const resolve = useCallback(
    async (action: LaunchFileIntentAction) => {
      if (!current || resolvingRef.current) return;
      resolvingRef.current = true;
      setResolving(true);
      let consumed = false;
      try {
        const resolved = await resolveLaunchFileIntent(current.id, action);
        consumed = true;
        if (!resolved) return;
        if (resolved.libraryGrant) {
          const grants = await listLibraryGrants();
          setLibraryFolders(grants.map((grant) => grant.path));
          await scanFolder(resolved.libraryGrant.path);
        }
        const metadata = await getTrackMetadata(resolved.filePath);
        await startPlayback(toTrack(metadata));
      } catch (error) {
        reportError('Failed to open the selected audio file', { source: 'file-open', error });
      } finally {
        // Failed authorization leaves the native request pending for Play once or Cancel.
        if (consumed) finish(current.id);
        resolvingRef.current = false;
        setResolving(false);
      }
    },
    [current, finish, scanFolder, setLibraryFolders],
  );

  return useMemo(() => {
    if (!current) return null;
    return {
      title: 'Open audio file',
      message: `How should Tarab open “${current.displayName}”? Importing adds the folder below to your library.`,
      detail: current.folderPath,
      confirmLabel: 'Play once',
      secondaryLabel: 'Import folder',
      cancelLabel: 'Cancel',
      busy: resolving,
      onConfirm: () => void resolve('playOnce'),
      onSecondary: () => void resolve('importFolder'),
      onCancel: () => void resolve('cancel'),
      onDismiss: () => undefined,
    };
  }, [current, resolve, resolving]);
}
