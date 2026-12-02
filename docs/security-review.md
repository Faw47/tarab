# Security Review Notes

## Trust Boundaries

Tarab has three primary boundaries:

- Renderer UI: trusted for presentation and user intent, but not for arbitrary filesystem reads or writes.
- Tauri/Rust commands: trusted boundary for scanning, metadata extraction, cache maintenance, database mutation, and path validation.
- External services and OS integrations: LRCLIB/network calls, autostart, global shortcuts, and the Rust library watcher.

Custom application commands are main-window-only. The mini player listens for snapshots and sends a fixed set of typed playback and window intents through its scoped plugin.

## Filesystem Policy

Renderer filesystem access is not enabled. The Rust native picker creates persistent library grants. Renderer paths cannot add or widen grants. Library watching runs through `watch_library_paths` after folders are validated against the native grant store. Text reads, text writes, directory creation, directory listing, stat, exists, watch, and unwatch permissions must stay out of renderer capabilities.

File mutation should continue to run through Rust commands that validate the selected library root before deleting database records, writing cache files, or touching local paths. Removing a library folder removes indexed records only and must not delete music files from disk.

Reconciliation uses single-use evidence from native traversal. The main renderer supplies metadata
for discovered files. Rust checks current grant scope and path absence before removing cached rows.

File associations enter a bounded native pending-intent queue. The main renderer receives an opaque request ID, a display name, and the full parent folder path for the consent prompt. A Play once decision authorizes the exact selected file for one accepted playback request. An Import folder decision authorizes a specific folder. New and reauthorized grants exclude filesystem roots and the bare home directory.

Audio and metadata read the resolved file path returned by the grant check. Linux, macOS, and Windows open resolved path components relative to directory handles. Windows holds the parent chain through file moves and staged writes. File moves and Trash restore refuse to replace an occupied destination. A move keeps the verified destination copy if it cannot remove the source. Tarab retains its Trash recovery record if the copy is in Trash. Tag edits read and write through the same staging file handle.

External playback links require confirmation for the displayed track. The track menu copies a random link ID stored in this library, and the database indexes it for lookup. Upgrades preserve legacy IDs for tracks already in the library. Link diagnostics record the event kind and count.

## Privacy and network access

Tarab has no analytics, crash-reporting, or error-telemetry client. The production CSP does not allow third-party network hosts.

The renderer diagnostic logger redacts local paths. Native application log targets and the startup
error file redact the home-directory prefix.

LRCLIB is the only application data service. It is disabled by default. The Rust request path checks the persisted opt-in before sending title, artist, album, and duration. The client rejects redirects and enforces the configured HTTPS endpoint, bounded fields, short timeouts, and a bounded response body. Request errors omit the URL and its query.

## Dependency Audit Exceptions

Run `pnpm audit:dependencies` for the reviewed production audit gate. The Rust audit currently ignores only `RUSTSEC-2026-0194` and `RUSTSEC-2026-0195` for `quick-xml 0.39.4`: that version is used exclusively by `wayland-scanner 0.31.10` to parse dependency-owned Wayland protocol XML during Linux builds. Tarab does not pass user-controlled XML to it, and no patched `wayland-scanner` release is currently available. Remove both ignores as soon as the upstream scanner moves to `quick-xml >=0.41`.

## Current Validation Commands

Run these before release-oriented changes:

```sh
pnpm verify:release
pnpm audit --prod
cargo audit
```

`pnpm verify:release` covers TypeScript, Biome, Vitest, the IPC contract, the production build, Storybook, Knip, Rust formatting, Rust tests, and strict Clippy. If `cargo audit` is not installed, install it with `cargo install cargo-audit` and rerun the audit, or record that the audit tool was unavailable for that pass.
