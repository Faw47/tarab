# AGENTS.md

Guidance for contributors and coding agents working in this repository.

## Scope

This project is a Tauri desktop app with a React frontend and Rust backend.

- Frontend: `src/`
- Backend: `src-tauri/src/`
- Desktop integration shell: `src-tauri/src/desktop_integration.rs`

## Toolchain

- Use the repo-pinned Node runtime from `.nvmrc` (`v22.18.0`) before JS dependency changes:
  - `nvm use`
- Package manager is `pnpm` (see `packageManager` in `package.json`).

## Core Architecture Rules

1. Main window state is the source of truth.
2. Mini window is a controlled surface (snapshot + control intents), not a state owner.
3. Desktop-originated actions (tray/app menu/media keys) should route through `desktop-control-action` to main window.
4. Keep IPC payloads typed on both sides (avoid ad-hoc JSON blobs).
5. Application commands are main-window-only at the invoke-handler boundary. The mini player listens for snapshots and sends typed intents through its dedicated `mini-player` plugin permission.
6. `src/lib/playback-actions.ts` serializes transport IPC and queue-entry selection for `PlaybackCoordinator` and its named exports. Play and Stop supersede earlier requests that are still waiting to dispatch. The native audio thread acknowledges Play and crossfade after decoding playable samples and installing the source. The renderer commits that acknowledgement before the next request. Startup failures preserve the active source and distinguish file failures from output failures. Native Play, Stop, crossfade and gapless preload use monotonic generations. The audio command thread owns gapless source changes. Renderer event handlers must reject events from retired generations. Lyrics editor playback selects the edited track and guards seeks with its file path.

## Persistence

- **Library authority**: Rust owns persistent folder grants in app data file **`library-grants.json`**. The renderer settings list is a display cache only. Library grant creation must use `select_library_folder`; do not restore a renderer command that accepts arbitrary root paths.
- **File associations**: native launches create opaque pending intents. **Play once** grants one exact file for one accepted playback request. **Import folder** creates a persistent native grant. **Cancel** discards the request.
- **Player session** (queue, position, speed, volume, boost, flags): fixed native store commands persist the
  small state in **`tarab-player.dat`**, key **`player-state`**, and the queue IDs in
  **`tarab-player-queue.dat`**, key **`queue`** (`src/features/app/player-state-store.ts`). The
  queue is written only when it changes, so position saves stay small; sessions saved before the
  split keep the queue inline and move it on the next save. The renderer cannot choose a store
  path. On first load, if that key is empty, the app migrates from
  legacy **`session.json`** using the Rust command `load_playback_session`.
- Player-state writes use a monotonic revision and one serialized latest-wins queue. Do not save
  before hydration completes. On native quit, capture the current snapshot, await the write
  queue, and acknowledge the exit request. On Windows, an exit without an acknowledgement
  checkpoints the native position for the same saved track and preserves the saved queue.
  Hiding the main window keeps the session running.
- **Audio output**: the setting `outputDevice` in `settings-store` is applied to the engine with `set_audio_output_device` (see `list_audio_output_devices` / `enumerate_output_devices` in `audio.rs`). Switching device stops the current stream on the backend. The audio thread reopens output the same way (`RecoverOutput`) when the sample counter stops for 2 s while playing (device removed) and, on Windows while following the system default, when the default device name changes. If that reopen fails, the backend stops playback and drops the stream, so the next Play opens a fresh one.
- **Gapless**: when `gapless` is on and `crossfadeSeconds` is 0, `playback-near-end` triggers `preload_next_track`, which appends the next decoded source to the current `rodio::Sink`. The backend emits `playback-ended` with `{ seamless: true }` on the first sample of the follow-on track; `usePlaybackLifecycle` advances the queue without calling `play_track` again.
- **Library scans**: Rust keeps the current reconciliation traversal and sends paths to the main
  window in bounded 500-path events. The renderer submits metadata with a single-use reconciliation
  ID valid for 30 minutes after traversal. Rust applies the updates in one transaction and removes
  rows only after a complete traversal omits them and a fresh check confirms their paths are absent.
  Cancellation, a newer scan, or a change in folder authority prevents a pending commit. The native
  watcher watches resolved paths and reports changes using the configured folder spelling.
- **Mini player window**: declared in `tauri.conf.json` (`mini-player.html`, 320×92, transparent, undecorated). `desktop_open_mini_window` shows it and moves it with `tauri-plugin-positioner` (`Position::BottomRight`). The Vite build includes a second entry (`mini-player.html` → `src/mini-player.tsx`).
- **Library database/cache**: app-owned files use the `com.fawaz.tarab` directory. Existing `music-player` directories migrate in place on first access.
- **Recoverable file removal**: normal disk removal uses app-owned recoverable Trash with one
  persistent token per successful file. Restore must validate the token and original target,
  restore the database snapshot, and retain the recovery record after any partial failure.
- **Playlist retries**: add, remove, and reorder commands require a mutation ID. A repeated ID for
  the same request returns its cached `PlaylistDetail`. Reorder requires the existing track order
  as a precondition and preserves each entry's metadata.

## Desktop Integration Notes

- Feature toggles live in `src/store/settings-store.ts`:
  - `desktopStatusIconEnabled`
  - `desktopMediaKeysEnabled`
  - `desktopMiniWindowEnabled`
  - `hideToStatusIconOnClose`
- Media keys/global shortcut registration is best-effort; do not crash app on registration failure.
- The main window sets `backgroundThrottling: "disabled"` because its renderer owns queue advance, media-key handling and tray quit while hidden to the status icon. Keep it; `scripts/check-release-config.mjs` enforces it (effective on macOS 14+, unsupported by Tauri on Windows and Linux).
- The main window starts with `visible: false` to avoid flashing on login. `useAppStartupEffects` shows ordinary launches after checking the native `--minimized` flag; autostart stays hidden only if the persisted status icon is enabled. If settings hydration stalls for 3 s or the native status icon is unavailable, show the window rather than trapping the user in a hidden app. Secondary launches focus the existing window. Do not restore an unconditional startup show.
- Vendored media plugin exists at `src-tauri/vendor/tauri-plugin-media/` and contains local safety patches.

## When Editing Rust Desktop Shell Code

- Preserve startup stability: setup failures for optional integrations should degrade gracefully.
- Avoid panics from Objective-C class lookups in macOS media handling.
- Prefer logging + fallback over failing app bootstrap.

## When Editing UI

- Follow `docs/design/design_language.md` for spacing, motion, contrast, and glass behavior in standard themes.
- Follow `docs/design/neobrutalism_design.md` for the Neobrutalism theme to maintain strict high-contrast and mechanical standards.
- For dynamic accent foreground colors, guard readability with luminance logic.
- Maintain reduced-effects behavior gates where present.

## Liquid app-shell WebGL (single canvas)

- In the **liquid-glass** layout only, [`AppShellLiquidWebGL`](src/components/shell/AppShellLiquidWebGL.tsx) mounts **one** fixed, orthographic R3F `Canvas` (`pointer-events: none`, `z-0`): full-viewport metaball background plus the top-bar aurora strip and scan particles in the same GL context. [`TopBar`](src/components/navigation/TopBar.tsx) no longer embeds its own canvas; it feeds normalized header pointer + search focus into the shell via props/refs from [`App`](src/App.tsx). CSS `backdrop-filter` on the header remains the primary glass; shaders add motion (not DOM refraction).
- **Exception:** The mini-player HTML entry keeps its separate rendering surface.
- [`LiquidBg`](src/components/ui/liquid-glass.tsx) remains a **standalone** full-viewport option (second context) for demos or embeds; the main window uses the shell instead.
- The shell renders on demand at 30 fps (`ShellFrameTicker`, `frameloop="demand"`) and DPR 1, with no frames while paused. The camera has an explicit -1..1 frustum (R3F's default orthographic frustum is in pixels), and palette colors reach the shaders unlinearized (`shaderColor`). When **Animated background** is on, `LiquidHomeAmbientBackdrop` sits above the canvas without its opaque base (`overShell`), so the metaballs show through it.
- Respect **`reducedEffects`**, **`usePrefersReducedMotion`**, and **`document.visibilityState`** (shader time pauses when hidden; reduced motion / effects unmount the shell canvas). Drag uses `data-tauri-drag-region` above the WebGL layer (`TopBar` content stays `z-10` over `z-0`).
- **Do not** add full-window post chains or render-target refraction of HTML here without an explicit product decision (cost and maintenance).

## Validation Checklist (before handing off)

Run:

```bash
pnpm -s tsc --noEmit
cargo check --manifest-path src-tauri/Cargo.toml
```

If settings primitives, shared UI states, or theme tokens changed, also run:

```bash
pnpm build:storybook
```

If desktop shell changes were made, also run:

```bash
cargo run --manifest-path src-tauri/Cargo.toml
```

Expected startup behavior:

- App should launch without panic.
- If media keys are unavailable, a warning may be logged but app must continue running.

Liquid shell WebGL (optional manual check):

- With **Reduced effects** off: full-window liquid background plus header aurora; search focus and scroll slightly change the header; finishing a library scan can trigger a short particle burst.
- With **Reduced effects** or system **reduce motion** on: no app-shell WebGL canvas (CSS glass / solid fallback only).
- Window backgrounded: shader time should not advance while `document.hidden`.

## Documentation Hygiene

If behavior changes (desktop controls, window lifecycle, settings, motion/contrast standards), update:

- `README.md`
- `docs/design/design_language.md`
- `docs/release-hardening.md` for release permissions, updater, dependency, or desktop-shell risk changes.
- this `AGENTS.md` when workflow or architecture expectations change.
