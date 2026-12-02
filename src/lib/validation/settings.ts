import { z } from 'zod';

export const AppThemeSchema = z.enum(['liquid-glass', 'neobrutalism']);
export const NavModeSchema = z.enum(['iconRail', 'topNav']);

export const GlobalShortcutsSchema = z.object({
  playPause: z.string().optional().catch(undefined),
  next: z.string().optional().catch(undefined),
  previous: z.string().optional().catch(undefined),
});

export const SettingsSchema = z
  .object({
    theme: AppThemeSchema,
    lyricsEnabled: z.boolean(),
    backgroundEnabled: z.boolean(),
    libraryFolders: z.array(z.string()),
    outputDevice: z.string(),
    autoWatch: z.boolean(),
    followSymlinks: z.boolean(),
    downloadArtwork: z.boolean(),
    autoLyrics: z.boolean(),
    compactMode: z.boolean(),
    reducedEffects: z.boolean(),
    gapless: z.boolean(),
    crossfadeSeconds: z.number().min(0).max(12),
    miniPlayerVolumeVisible: z.boolean(),
    miniPlayerCollapsed: z.boolean(),
    desktopStatusIconEnabled: z.boolean(),
    desktopMediaKeysEnabled: z.boolean(),
    desktopMiniWindowEnabled: z.boolean(),
    hideToStatusIconOnClose: z.boolean(),
    shuffleHistorySize: z.int().min(5).max(300),
    smartShuffleEnabled: z.boolean().optional(),
    cacheSizeLimitMb: z.int().min(50).max(1000),
    clearCacheOnStartup: z.boolean(),
    fullscreenPlayerLayout: z.boolean(),
    navMode: NavModeSchema,
    fullscreenHideCoverArt: z.boolean(),
    fullscreenLyricSize: z.int().min(1).max(100),
    fullscreenLyricAlignment: z.enum(['left', 'center', 'right']),
    fullscreenBackgroundAnimation: z.enum(['pan', 'pulse', 'none']),
    fullscreenBackgroundBlur: z.number().min(0).max(50),
    globalShortcutsEnabled: z.boolean(),
    shortcuts: GlobalShortcutsSchema,
    autostartEnabled: z.boolean(),
  })
  .partial();

export type ValidatedSettings = z.infer<typeof SettingsSchema>;

export function readValidSettings(value: unknown): ValidatedSettings {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return {};

  return Object.fromEntries(
    Object.entries(SettingsSchema.shape).flatMap(([key, schema]) => {
      const result = schema.safeParse(Reflect.get(value, key));
      return result.success && result.data !== undefined ? [[key, result.data]] : [];
    }),
  );
}
