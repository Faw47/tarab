import { useEffect, useRef, useState } from 'react';
import type { ConfirmDialogProps } from '../../components/ui/ConfirmDialog';
import { startPlayback } from '../../lib/playback-actions';
import { reportError } from '../../lib/report-error';
import { dbGetTrackByPublicId } from '../../lib/tauri-commands';
import { deepLinks } from '../../platform/deepLinks';
import { logger } from '../../platform/logger';
import type { Track } from '../../types';
import { mapDbTrackToTrack } from '../library/api';

const DOMAIN = 'DeepLinkBridge';
const PUBLIC_TRACK_ID = /^(?:v2-)?[a-f0-9]{64}$/i;
const MAX_SEARCH_QUERY_LENGTH = 200;
const MAX_PENDING_PLAY_REQUESTS = 8;

export type DeepLinkIntent = { kind: 'search'; query: string } | { kind: 'play'; publicId: string };

export const parseDeepLink = (value: string): DeepLinkIntent | null => {
  const url = new URL(value);
  if (url.protocol !== 'tarab:' || url.hostname !== 'open' || url.username || url.password) {
    return null;
  }
  const path = url.pathname.replace(/^\/+|\/+$/g, '');
  if (path === 'search') {
    const query = url.searchParams.get('q')?.trim() ?? '';
    if (!query || query.length > MAX_SEARCH_QUERY_LENGTH) return null;
    return { kind: 'search', query };
  }
  if (path === 'play') {
    const publicId = url.searchParams.get('id') ?? '';
    if (!PUBLIC_TRACK_ID.test(publicId)) return null;
    return { kind: 'play', publicId: publicId.toLowerCase() };
  }
  return null;
};

interface UseDeepLinkBridgeOptions {
  onSearch: (query: string) => void;
}

/**
 * Hook to handle incoming deep links.
 * Routes deep links to application actions.
 */
export function useDeepLinkBridge({
  onSearch,
}: UseDeepLinkBridgeOptions): ConfirmDialogProps | null {
  const [requests, setRequests] = useState<{ publicId: string }[]>([]);
  const [resolved, setResolved] = useState<{ request: { publicId: string }; track: Track } | null>(
    null,
  );
  const [busy, setBusy] = useState(false);
  const accepting = useRef(false);
  const search = useRef(onSearch);
  const request = requests[0];

  useEffect(() => {
    search.current = onSearch;
  }, [onSearch]);

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | undefined;
    let pendingStartupLinks: string[] | null = [];
    const startupMirrors = new Map<string, number>();

    const handleLink = (url: string) => {
      try {
        const intent = parseDeepLink(url);
        if (!intent) {
          logger.warn(DOMAIN, 'Ignoring unsupported deep link');
          return;
        }
        logger.info(DOMAIN, 'Handling deep link', { kind: intent.kind });
        if (intent.kind === 'search') {
          search.current(intent.query);
          return;
        }
        setRequests((pending) =>
          pending.length < MAX_PENDING_PLAY_REQUESTS
            ? [...pending, { publicId: intent.publicId }]
            : pending,
        );
      } catch (error) {
        logger.error(DOMAIN, 'Ignoring malformed deep link', error);
      }
    };

    const receiveLink = (url: string) => {
      if (!active) return;
      if (pendingStartupLinks) {
        if (pendingStartupLinks.length < MAX_PENDING_PLAY_REQUESTS) pendingStartupLinks.push(url);
        return;
      }
      const mirrorDeadline = startupMirrors.get(url);
      if (mirrorDeadline !== undefined) {
        startupMirrors.delete(url);
        if (Date.now() < mirrorDeadline) return;
      }
      handleLink(url);
    };

    void (async () => {
      const cleanup = await deepLinks.listen(receiveLink);
      if (!active) {
        cleanup();
        return;
      }
      unlisten = cleanup;
      const initial = await deepLinks.getInitial().catch((error) => {
        if (active) logger.error(DOMAIN, 'Failed to load startup deep links', error);
        return [];
      });
      if (!active) return;
      for (const url of new Set(initial)) {
        handleLink(url);
        // The native listener can replay a launch URL already returned by getInitial().
        startupMirrors.set(url, Date.now() + 1000);
      }
      const buffered = pendingStartupLinks;
      pendingStartupLinks = null;
      buffered?.forEach(receiveLink);
    })().catch((error) => {
      if (active) logger.error(DOMAIN, 'Failed to setup deep link listener', error);
    });

    return () => {
      active = false;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    if (!request) return;
    let active = true;
    void dbGetTrackByPublicId(request.publicId)
      .then((track) => {
        if (!active) return;
        if (track) {
          setResolved({ request, track: mapDbTrackToTrack(track) });
        } else {
          reportError('The linked track is not in this library', { source: 'deep-link' });
          setRequests((pending) => (pending[0] === request ? pending.slice(1) : pending));
        }
      })
      .catch((error) => {
        if (!active) return;
        reportError('Failed to open the linked track', { source: 'deep-link', error });
        setRequests((pending) => (pending[0] === request ? pending.slice(1) : pending));
      });
    return () => {
      active = false;
    };
  }, [request]);

  if (!resolved || resolved.request !== request) return null;
  const dismiss = () =>
    setRequests((pending) => (pending[0] === request ? pending.slice(1) : pending));
  return {
    title: 'Play linked track?',
    message: `An external link is asking Tarab to play “${resolved.track.title}”.`,
    confirmLabel: 'Play',
    busy,
    onConfirm: () => {
      if (accepting.current) return;
      accepting.current = true;
      setBusy(true);
      void startPlayback(resolved.track)
        .catch((error) =>
          reportError('Failed to play the linked track', { source: 'deep-link', error }),
        )
        .finally(() => {
          accepting.current = false;
          setBusy(false);
          dismiss();
        });
    },
    onCancel: () => {
      if (!accepting.current) dismiss();
    },
    onDismiss: () => undefined,
  };
}
