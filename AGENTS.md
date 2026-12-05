# Agent guidance

## Ownership and trust boundaries

- Rust owns persistent library authority and filesystem mutations. Do not accept arbitrary renderer paths or let the renderer choose native store locations.
- The main window owns app and playback state. The mini-player is a controlled snapshot-and-intent surface; route desktop actions to the main window through typed events.
- Keep IPC payloads typed and use the existing playback coordinator and generation handling for source changes.
- Preserve idempotency for retryable playlist mutations and retain recovery records after partial restore failures.
- Optional desktop integrations must degrade gracefully; log failures rather than aborting startup.

## UI decisions

- Follow `docs/design/design_language.md` for standard themes and `docs/design/neobrutalism_design.md` for Neobrutalism.
- Preserve readable foregrounds for dynamic accents and respect reduced-effects behavior.

## Documentation

Update the user-facing and design documentation when behavior, settings, desktop controls, or visual standards change. Keep implementation details in code and tests rather than duplicating them here.
