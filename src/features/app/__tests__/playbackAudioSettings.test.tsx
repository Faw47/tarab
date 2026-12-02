import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { usePlayerStore } from '../../../store/player-store';
import { PlaybackSettingsForm } from '../../settings/components/SettingsForms';
import { flushPlayerStateWrites, markPlayerStateHydrated } from '../player-state-store';
import { useAppSessionPersistence } from '../useAppSessionPersistence';
import { usePlaybackSettingsSync } from '../usePlaybackSettingsSync';

const { invoke } = vi.hoisted(() => ({
  invoke: vi.fn(async (command: string) => (command === 'list_audio_output_devices' ? [] : null)),
}));

vi.mock('@tauri-apps/api/core', () => ({ invoke }));

function MainWindowHooks() {
  usePlaybackSettingsSync();
  useAppSessionPersistence({ currentView: 'settings', albumDetails: null });
  return null;
}

describe('playback audio settings', () => {
  beforeEach(() => {
    invoke.mockClear();
    usePlayerStore.setState({ playbackSpeed: 1, boosterLevel: 1 });
    markPlayerStateHydrated();
  });

  it('shows that changing speed changes pitch and applies the selected speed', async () => {
    render(
      <>
        <MainWindowHooks />
        <PlaybackSettingsForm />
      </>,
    );

    const speed = screen.getByRole('slider', { name: 'Speed and pitch' });
    fireEvent.change(speed, { target: { value: '1.25' } });

    expect(speed).toHaveAttribute('aria-valuetext', '1.25×');
    await waitFor(() => expect(invoke).toHaveBeenCalledWith('set_playback_speed', { speed: 1.25 }));
    await flushPlayerStateWrites();
  });

  it('applies and persists volume boost changes in the main window without a loaded track', async () => {
    render(
      <>
        <MainWindowHooks />
        <PlaybackSettingsForm />
      </>,
    );

    const booster = screen.getByRole('slider', { name: 'Volume boost' });
    expect(booster).toHaveAttribute('aria-valuetext', 'Off');
    fireEvent.change(booster, { target: { value: '1.75' } });

    expect(booster).toHaveAttribute('aria-valuetext', '+75%');
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('fixed_store_set', {
        store: 'player',
        key: 'player-state',
        value: expect.objectContaining({ boosterLevel: 1.75, currentTrackId: null }),
      });
      expect(invoke).toHaveBeenCalledWith('set_audio_booster', { level: 1.75 });
    });
    await flushPlayerStateWrites();
  });
});
