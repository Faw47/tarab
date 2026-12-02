import { fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { usePlayerStore } from '../../../store/player-store';
import type { Track } from '../../../types';
import { PillMiniPlayer } from '../PillMiniPlayer';

const track = {
  id: '/music/track.flac',
  filePath: '/music/track.flac',
  title: 'A track',
  artist: 'An artist',
  album: 'An album',
  duration: 120,
  hasCoverArt: false,
} as Track;

describe('collapsed player', () => {
  afterEach(() => usePlayerStore.setState(usePlayerStore.getInitialState()));

  it('provides a native expand button separate from playback', () => {
    usePlayerStore.setState({ currentTrack: track, isPlaying: false });
    const expand = vi.fn();
    render(<PillMiniPlayer onExpand={expand} />);

    const expandButton = screen.getByRole('button', { name: 'Expand player' });
    const playButton = screen.getByRole('button', { name: 'Play' });
    expect(expandButton).not.toContainElement(playButton);
    expandButton.focus();
    expect(expandButton).toHaveFocus();
    fireEvent.click(expandButton);
    expect(expand).toHaveBeenCalledOnce();
  });
});
