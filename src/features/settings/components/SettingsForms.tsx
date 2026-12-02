import { disable, enable, isEnabled } from '@tauri-apps/plugin-autostart';
import { Eye, HardDrive, Layout, ListMusic, Monitor, Shuffle, Volume2 } from 'lucide-react';
import { type KeyboardEvent, memo, useCallback, useEffect, useMemo, useRef, useState } from 'react';

import {
  SettingsRow,
  SettingsSection,
  SettingsSegmentedControl,
  SettingsSelect,
  SettingsSlider,
  SettingsSwitch,
} from '../../../components/settings/primitives';
import { liquidGlassSettingsTextInputClassName } from '../../../lib/liquid-glass-settings-ui';
import { reportError } from '../../../lib/report-error';
import { type AudioOutputDeviceInfo, listAudioOutputDevices } from '../../../lib/tauri-commands';
import { cn } from '../../../lib/utils';
import { usePlayerStore } from '../../../store/player-store';
import { DEFAULT_SHORTCUTS, useSettingsStore } from '../../../store/settings-store';

/* --- PLAYBACK ------------------------------------------------------------ */

export const PlaybackSettingsForm = memo(() => {
  const gapless = useSettingsStore((s) => s.gapless);
  const crossfadeSeconds = useSettingsStore((s) => s.crossfadeSeconds);
  const shuffleHistorySize = useSettingsStore((s) => s.shuffleHistorySize);
  const smartShuffleEnabled = useSettingsStore((s) => s.smartShuffleEnabled);

  const setGapless = useSettingsStore((s) => s.setGapless);
  const setCrossfadeSeconds = useSettingsStore((s) => s.setCrossfadeSeconds);
  const setShuffleHistorySize = useSettingsStore((s) => s.setShuffleHistorySize);
  const setSmartShuffleEnabled = useSettingsStore((s) => s.setSmartShuffleEnabled);

  const outputDevice = useSettingsStore((s) => s.outputDevice);
  const setOutputDevice = useSettingsStore((s) => s.setOutputDevice);
  const playbackSpeed = usePlayerStore((s) => s.playbackSpeed);
  const setPlaybackSpeed = usePlayerStore((s) => s.setPlaybackSpeed);
  const boosterLevel = usePlayerStore((s) => s.boosterLevel);
  const setBoosterLevel = usePlayerStore((s) => s.setBoosterLevel);

  const [devices, setDevices] = useState<AudioOutputDeviceInfo[]>([]);
  const [devicesError, setDevicesError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    void listAudioOutputDevices()
      .then((list) => {
        if (cancelled) return;
        setDevices(list);
        setDevicesError(null);
      })
      .catch((err) => {
        if (cancelled) return;
        setDevicesError(err instanceof Error ? err.message : 'Failed to list audio output devices');
        setDevices([]);
      });

    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (devices.length === 0) return;
    const ids = new Set(devices.map((d) => d.id));
    if (outputDevice !== 'system' && !ids.has(outputDevice)) setOutputDevice('system');
  }, [devices, outputDevice, setOutputDevice]);

  const handleOutputDeviceChange = (deviceId: string) => {
    setOutputDevice(deviceId);
  };

  const outputDevices = useMemo(() => {
    const seen = new Set<string>();
    return [{ id: 'system', name: 'System default' }, ...devices].filter((device) => {
      if (seen.has(device.id)) return false;
      seen.add(device.id);
      return true;
    });
  }, [devices]);

  return (
    <>
      <SettingsSection
        title="Transition"
        description="Control how track boundaries behave during continuous playback."
        icon={<ListMusic size={16} />}
      >
        <SettingsSwitch
          label="Gapless playback"
          checked={gapless}
          onChange={setGapless}
          description="Eliminate silence between tracks when possible."
        />
        <SettingsRow
          label="Crossfade"
          description="Blend the outgoing and incoming track for smoother transitions."
          control={
            <SettingsSlider
              label="Crossfade duration"
              min={0}
              max={12}
              step={1}
              value={crossfadeSeconds}
              valueLabel={`${crossfadeSeconds}s`}
              onChange={setCrossfadeSeconds}
            />
          }
        />
      </SettingsSection>

      <SettingsSection
        title="Queue and Shuffle"
        description="Tune shuffle memory without changing library data."
        icon={<Shuffle size={16} />}
      >
        <SettingsRow
          label="Shuffle history pool"
          description="How many recently played tracks to remember before repeating them in shuffle mode."
          control={
            <SettingsSlider
              label="Shuffle history pool size"
              min={5}
              max={300}
              step={5}
              value={shuffleHistorySize}
              valueLabel={`${shuffleHistorySize} tracks`}
              onChange={setShuffleHistorySize}
            />
          }
        />
        <SettingsSwitch
          label="Smart shuffle"
          checked={smartShuffleEnabled}
          onChange={setSmartShuffleEnabled}
          description="Bias Shuffle All toward less-played tracks and titles not heard in 7+ days."
        />
      </SettingsSection>

      <SettingsSection title="Sound" icon={<Volume2 size={16} />}>
        <SettingsRow
          label="Speed and pitch"
          description="Slower playback lowers pitch. Faster playback raises pitch."
          control={
            <SettingsSlider
              label="Speed and pitch"
              min={0.5}
              max={2}
              step={0.05}
              value={playbackSpeed}
              valueLabel={`${playbackSpeed}×`}
              onChange={setPlaybackSpeed}
            />
          }
        />
        <SettingsRow
          label="Volume boost"
          description="Amplify quiet tracks and soften loud peaks."
          control={
            <SettingsSlider
              label="Volume boost"
              min={1}
              max={2}
              step={0.05}
              value={boosterLevel}
              valueLabel={boosterLevel === 1 ? 'Off' : `+${Math.round((boosterLevel - 1) * 100)}%`}
              onChange={setBoosterLevel}
            />
          }
        />
      </SettingsSection>

      <SettingsSection
        title="Output Device"
        description="Choose where Tarab sends audio."
        icon={<HardDrive size={16} />}
      >
        <SettingsRow
          label="Output device"
          description={devicesError ?? 'Use the system default device or a detected output target.'}
          control={
            <SettingsSelect
              value={outputDevice}
              onChange={(value) => void handleOutputDeviceChange(value)}
              aria-label="Select audio output device"
            >
              {outputDevices.map((d) => (
                <option key={d.id} value={d.id}>
                  {d.name}
                </option>
              ))}
            </SettingsSelect>
          }
        />
      </SettingsSection>
    </>
  );
});
PlaybackSettingsForm.displayName = 'PlaybackSettingsForm';

/* --- DESKTOP ------------------------------------------------------------- */

export const DesktopIntegrationForm = memo(() => {
  const isNeobrutalism = useSettingsStore((s) => s.theme === 'neobrutalism');
  const desktopStatusIconEnabled = useSettingsStore((s) => s.desktopStatusIconEnabled);
  const desktopMediaKeysEnabled = useSettingsStore((s) => s.desktopMediaKeysEnabled);
  const desktopMiniWindowEnabled = useSettingsStore((s) => s.desktopMiniWindowEnabled);
  const hideToStatusIconOnClose = useSettingsStore((s) => s.hideToStatusIconOnClose);
  const globalShortcutsEnabled = useSettingsStore((s) => s.globalShortcutsEnabled);
  const shortcuts = useSettingsStore((s) => s.shortcuts);
  const autostartEnabled = useSettingsStore((s) => s.autostartEnabled);

  const setDesktopStatusIconEnabled = useSettingsStore((s) => s.setDesktopStatusIconEnabled);
  const setDesktopMediaKeysEnabled = useSettingsStore((s) => s.setDesktopMediaKeysEnabled);
  const setDesktopMiniWindowEnabled = useSettingsStore((s) => s.setDesktopMiniWindowEnabled);
  const setHideToStatusIconOnClose = useSettingsStore((s) => s.setHideToStatusIconOnClose);
  const setGlobalShortcutsEnabled = useSettingsStore((s) => s.setGlobalShortcutsEnabled);
  const setShortcut = useSettingsStore((s) => s.setShortcut);
  const setAutostartEnabled = useSettingsStore((s) => s.setAutostartEnabled);

  const autostartHydratedRef = useRef(false);
  const skipNextShortcutCommitRef = useRef(false);

  const [draftPlayPause, setDraftPlayPause] = useState(shortcuts.playPause);
  const [draftNext, setDraftNext] = useState(shortcuts.next);
  const [draftPrevious, setDraftPrevious] = useState(shortcuts.previous);

  useEffect(() => {
    setDraftPlayPause(shortcuts.playPause);
    setDraftNext(shortcuts.next);
    setDraftPrevious(shortcuts.previous);
  }, [shortcuts]);

  const shouldSkipShortcutCommit = useCallback(() => {
    if (!skipNextShortcutCommitRef.current) return false;
    skipNextShortcutCommitRef.current = false;
    return true;
  }, []);

  const handleCommitPlayPause = useCallback(() => {
    if (shouldSkipShortcutCommit()) return;
    const nextValue = draftPlayPause.trim() || DEFAULT_SHORTCUTS.playPause;
    setDraftPlayPause(nextValue);
    setShortcut('playPause', nextValue);
  }, [draftPlayPause, setShortcut, shouldSkipShortcutCommit]);

  const handleCommitNext = useCallback(() => {
    if (shouldSkipShortcutCommit()) return;
    const nextValue = draftNext.trim() || DEFAULT_SHORTCUTS.next;
    setDraftNext(nextValue);
    setShortcut('next', nextValue);
  }, [draftNext, setShortcut, shouldSkipShortcutCommit]);

  const handleCommitPrevious = useCallback(() => {
    if (shouldSkipShortcutCommit()) return;
    const nextValue = draftPrevious.trim() || DEFAULT_SHORTCUTS.previous;
    setDraftPrevious(nextValue);
    setShortcut('previous', nextValue);
  }, [draftPrevious, setShortcut, shouldSkipShortcutCommit]);

  const handleShortcutInputKeyDown = useCallback(
    (event: KeyboardEvent<HTMLInputElement>, resetDraft: () => void) => {
      if (event.key === 'Enter') {
        event.currentTarget.blur();
        return;
      }

      if (event.key === 'Escape') {
        event.preventDefault();
        skipNextShortcutCommitRef.current = true;
        resetDraft();
        event.currentTarget.blur();
      }
    },
    [],
  );

  useEffect(() => {
    const syncAutostart = async () => {
      const wasHydrated = autostartHydratedRef.current;
      let currentlyEnabled: boolean | null = null;
      try {
        currentlyEnabled = await isEnabled();
        if (!wasHydrated) {
          autostartHydratedRef.current = true;
          if (currentlyEnabled !== autostartEnabled) {
            setAutostartEnabled(currentlyEnabled);
          }
          return;
        }
        if (currentlyEnabled !== autostartEnabled) {
          if (autostartEnabled) await enable();
          else await disable();
        }
      } catch (error) {
        if (wasHydrated) {
          if (currentlyEnabled !== null && currentlyEnabled !== autostartEnabled) {
            setAutostartEnabled(currentlyEnabled);
          }
          reportError('Failed to sync open at login', { source: 'desktop-settings', error });
        } else {
          reportError('Failed to read open at login setting', {
            source: 'desktop-settings',
            error,
          });
          autostartHydratedRef.current = true;
        }
      }
    };
    void syncAutostart();
  }, [autostartEnabled, setAutostartEnabled]);

  const shortcutInputClassName = cn(
    'w-full max-w-[14rem] outline-none transition-colors',
    isNeobrutalism
      ? 'rounded-none border-2 border-black bg-white px-2 py-1.5 text-xs text-black'
      : liquidGlassSettingsTextInputClassName('px-2 py-1.5 text-xs font-medium'),
  );

  return (
    <SettingsSection
      title="Tray, Media Keys, and Shortcuts"
      description="Configure the system integrations Tarab can control outside the main window."
      icon={<Monitor size={16} />}
    >
      <SettingsSwitch
        label="Open at login"
        description="Start Tarab automatically when you log in."
        checked={autostartEnabled}
        onChange={setAutostartEnabled}
      />
      <SettingsSwitch
        label="Status icon"
        description="Show a system status icon with playback controls."
        checked={desktopStatusIconEnabled}
        onChange={setDesktopStatusIconEnabled}
      />
      <SettingsSwitch
        label="Media keys"
        description="Handle hardware media keys and OS transport actions."
        checked={desktopMediaKeysEnabled}
        onChange={setDesktopMediaKeysEnabled}
      />
      <SettingsSwitch
        label="Custom global shortcuts"
        description="Configure custom system-wide key combinations."
        checked={globalShortcutsEnabled}
        onChange={setGlobalShortcutsEnabled}
      />

      {globalShortcutsEnabled ? (
        <>
          <SettingsRow
            label="Play/Pause shortcut"
            control={
              <input
                type="text"
                value={draftPlayPause}
                aria-label="Play/Pause shortcut"
                onChange={(e) => setDraftPlayPause(e.target.value)}
                onBlur={handleCommitPlayPause}
                onKeyDown={(e) =>
                  handleShortcutInputKeyDown(e, () => setDraftPlayPause(shortcuts.playPause))
                }
                className={shortcutInputClassName}
              />
            }
          />
          <SettingsRow
            label="Next shortcut"
            control={
              <input
                type="text"
                value={draftNext}
                aria-label="Next shortcut"
                onChange={(e) => setDraftNext(e.target.value)}
                onBlur={handleCommitNext}
                onKeyDown={(e) => handleShortcutInputKeyDown(e, () => setDraftNext(shortcuts.next))}
                className={shortcutInputClassName}
              />
            }
          />
          <SettingsRow
            label="Previous shortcut"
            control={
              <input
                type="text"
                value={draftPrevious}
                aria-label="Previous shortcut"
                onChange={(e) => setDraftPrevious(e.target.value)}
                onBlur={handleCommitPrevious}
                onKeyDown={(e) =>
                  handleShortcutInputKeyDown(e, () => setDraftPrevious(shortcuts.previous))
                }
                className={shortcutInputClassName}
              />
            }
          />
        </>
      ) : null}

      <SettingsSwitch
        label="Mini window"
        description="Allow compact always-on-top mini player window."
        checked={desktopMiniWindowEnabled}
        onChange={setDesktopMiniWindowEnabled}
      />
      <SettingsSwitch
        label="Hide on close"
        description="Hide to status icon instead of quitting."
        checked={hideToStatusIconOnClose}
        onChange={setHideToStatusIconOnClose}
      />
    </SettingsSection>
  );
});
DesktopIntegrationForm.displayName = 'DesktopIntegrationForm';

/* --- APPEARANCE ---------------------------------------------------------- */

export const AppearanceSettingsForm = memo(() => {
  const theme = useSettingsStore((s) => s.theme);
  const lyricsEnabled = useSettingsStore((s) => s.lyricsEnabled);
  const backgroundEnabled = useSettingsStore((s) => s.backgroundEnabled);
  const reducedEffects = useSettingsStore((s) => s.reducedEffects);
  const compactMode = useSettingsStore((s) => s.compactMode);
  const fullscreenPlayerLayout = useSettingsStore((s) => s.fullscreenPlayerLayout);
  const navMode = useSettingsStore((s) => s.navMode);

  const setTheme = useSettingsStore((s) => s.setTheme);
  const setLyricsEnabled = useSettingsStore((s) => s.setLyricsEnabled);
  const setBackgroundEnabled = useSettingsStore((s) => s.setBackgroundEnabled);
  const setReducedEffects = useSettingsStore((s) => s.setReducedEffects);
  const setCompactMode = useSettingsStore((s) => s.setCompactMode);
  const setFullscreenPlayerLayout = useSettingsStore((s) => s.setFullscreenPlayerLayout);
  const setNavMode = useSettingsStore((s) => s.setNavMode);

  return (
    <>
      <SettingsSection
        title="Theme and Effects"
        description="Keep the visual system aligned with the active app theme."
        icon={<Eye size={16} />}
      >
        <SettingsRow
          label="App theme"
          description="Switch between Tarab's glass and neobrutalist modes."
          control={
            <SettingsSegmentedControl
              ariaLabel="App theme"
              value={theme}
              onChange={(nextTheme) => setTheme(nextTheme)}
              options={[
                { value: 'liquid-glass', label: 'Liquid' },
                { value: 'neobrutalism', label: 'Neo' },
              ]}
            />
          }
        />
        <SettingsSwitch label="Show lyrics" checked={lyricsEnabled} onChange={setLyricsEnabled} />
        <SettingsSwitch
          label="Animated background"
          checked={backgroundEnabled}
          onChange={setBackgroundEnabled}
          description="Use blurred cover art as a reactive background."
        />
        <SettingsSwitch
          label="Reduced effects"
          checked={reducedEffects}
          onChange={setReducedEffects}
          description="Reduce heavier motion and visual effects."
        />
      </SettingsSection>

      <SettingsSection
        title="Layout"
        description="Adjust density, player layout, and app navigation."
        icon={<Layout size={16} />}
      >
        <SettingsSwitch label="Compact mode" checked={compactMode} onChange={setCompactMode} />
        <SettingsSwitch
          label="Fullscreen layout"
          checked={fullscreenPlayerLayout}
          onChange={setFullscreenPlayerLayout}
          description="Use a two-column fullscreen player view."
        />
        <SettingsRow
          label="Navigation style"
          control={
            <SettingsSegmentedControl
              ariaLabel="Navigation style"
              value={navMode}
              onChange={(nextMode) => setNavMode(nextMode)}
              options={[
                { value: 'iconRail', label: 'Rail' },
                { value: 'topNav', label: 'Top Bar' },
              ]}
            />
          }
        />
      </SettingsSection>
    </>
  );
});
AppearanceSettingsForm.displayName = 'AppearanceSettingsForm';
