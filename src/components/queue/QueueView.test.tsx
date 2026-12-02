import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { usePlayerStore } from '../../store/player-store';
import { useSettingsStore } from '../../store/settings-store';
import type { Track } from '../../types';
import { QueueView } from './QueueView';

vi.mock('@tauri-apps/api/core', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@tauri-apps/api/core')>()),
  invoke: () => Promise.resolve(null),
}));

const track = (index: number): Track => ({
  id: `track-${index}`,
  title: `Track ${index}`,
  artist: 'Artist',
  album: 'Album',
  year: null,
  duration: 120,
  filePath: `/music/${index}.mp3`,
  hasCoverArt: false,
  dateAdded: 0,
});

function setPlayingQueue(tracks: Track[]) {
  const player = usePlayerStore.getState();
  player.setQueue(tracks);
  const queue = usePlayerStore.getState().queue;
  player.setQueueIndex(1);
  player.setCurrentTrack(queue[1]);
  return queue;
}

afterEach(() => {
  usePlayerStore.setState(usePlayerStore.getInitialState());
  useSettingsStore.setState(useSettingsStore.getInitialState());
  vi.restoreAllMocks();
});

describe('empty queue', () => {
  it.each([
    'liquid-glass',
    'neobrutalism',
  ] as const)('opens Library from the %s empty state', (theme) => {
    usePlayerStore.getState().clearQueue();
    useSettingsStore.setState({ theme });
    const browse = vi.fn();
    render(<QueueView onBrowseLibrary={browse} />);

    fireEvent.click(screen.getByRole('button', { name: 'Browse Library' }));
    expect(browse).toHaveBeenCalledOnce();
  });
});

describe('upcoming queue', () => {
  it.each([
    'liquid-glass',
    'neobrutalism',
  ] as const)('reports the complete list size and positions in the %s theme', (theme) => {
    useSettingsStore.setState({ theme });
    setPlayingQueue(Array.from({ length: 125 }, (_, index) => track(index)));
    vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(288);
    vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(640);

    render(<QueueView onBrowseLibrary={vi.fn()} />);

    const list = screen.getByRole('list', { name: 'Up next' });
    const rows = within(list).getAllByRole('listitem');
    expect(rows.length).toBeLessThan(123);
    expect(rows[0]).toHaveAttribute('aria-setsize', '123');
    expect(rows[0]).toHaveAttribute('aria-posinset', '1');

    fireEvent.scroll(list, { target: { scrollTop: 7200 } });

    const middleRow = within(list)
      .getByRole('button', { name: 'Play Track 102' })
      .closest('[role="listitem"]');
    expect(middleRow).toHaveAttribute('aria-setsize', '123');
    expect(middleRow).toHaveAttribute('aria-posinset', '101');
  });

  it('moves a queue entry past the mounted window and keeps focus on the moved track', () => {
    const tracks = Array.from({ length: 125 }, (_, index) => track(index));
    tracks[3] = tracks[2];
    const queue = setPlayingQueue(tracks);
    vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(288);
    vi.spyOn(HTMLElement.prototype, 'offsetWidth', 'get').mockReturnValue(640);
    vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(288);
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockReturnValue(8856);

    render(<QueueView onBrowseLibrary={vi.fn()} />);

    const list = screen.getByRole('list', { name: 'Up next' });
    const handle = within(list).getByRole('button', { name: 'Reorder Track 2, position 1' });
    expect(within(list).queryByRole('button', { name: 'Play Track 124' })).toBeNull();
    Object.defineProperty(list, 'scrollTo', {
      value: ({ top = 0 }: ScrollToOptions) => {
        list.scrollTop = top;
      },
    });

    act(() => handle.focus());
    fireEvent.keyDown(handle, { key: ' ', code: 'Space' });
    fireEvent.keyDown(handle, { key: 'End', code: 'End' });
    expect(list.scrollTop).toBeGreaterThan(7000);
    fireEvent.scroll(list);

    expect(handle).toHaveFocus();
    expect(within(list).getByRole('button', { name: 'Play Track 124' })).toBeInTheDocument();
    expect(usePlayerStore.getState().queue).toBe(queue);

    fireEvent.keyDown(handle, { key: 'Enter', code: 'Enter' });

    const player = usePlayerStore.getState();
    expect(player.queueIndex).toBe(1);
    expect(player.currentTrack?._queueId).toBe(queue[1]._queueId);
    expect(player.queue[2]._queueId).toBe(queue[3]._queueId);
    expect(player.queue.at(-1)?._queueId).toBe(queue[2]._queueId);
    expect(
      within(list).getByRole('button', { name: 'Reorder Track 2, position 123' }),
    ).toHaveFocus();
    expect(screen.getByRole('status', { name: 'Queue reorder' })).toHaveTextContent(
      'Moved Track 2 to position 123 of 123.',
    );
  });

  it('leaves the order and focus in place when a keyboard move is cancelled', () => {
    const queue = setPlayingQueue([track(0), track(1), track(2), track(3)]);
    render(<QueueView onBrowseLibrary={vi.fn()} />);

    const list = screen.getByRole('list', { name: 'Up next' });
    const handle = within(list).getByRole('button', { name: 'Reorder Track 2, position 1' });
    act(() => handle.focus());
    fireEvent.keyDown(handle, { key: 'Enter', code: 'Enter' });
    fireEvent.keyDown(handle, { key: 'ArrowDown', code: 'ArrowDown' });
    expect(screen.getByRole('status', { name: 'Queue reorder' })).toHaveTextContent(
      'Destination position 2 of 2.',
    );
    fireEvent.keyDown(handle, { key: 'Escape', code: 'Escape' });

    expect(usePlayerStore.getState().queue).toBe(queue);
    expect(handle).toHaveFocus();
    expect(handle).toHaveAttribute('aria-pressed', 'false');
    expect(screen.getByRole('status', { name: 'Queue reorder' })).toHaveTextContent(
      'Reorder cancelled.',
    );
  });
});
