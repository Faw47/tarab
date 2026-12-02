# Tarab post-merge release-readiness audit — 2026-10-18

**Decision: NO-GO for a public 1.0.0 release.** This is a documented evidence review, not an assertion that all release tests were run.

**Original snapshot source revision:** `main` at `496fd54ae6097c8bae58fb97d14ee9d6cc19850e` immediately after PRs #21 and #22.
**Source of truth for finding names and dispositions:** `docs/audits/tarab-remediation-ledger.md` (160 entries).  
**Historical original audit:** `docs/audits/2026-10-17-tarab-comprehensive-audit.md`.  
**Release artifacts reference:** `docs/release-evidence-1.0.0.md` (dated 2026-07-28; not proof of October revision or signed distribution).  
**Review method:** The October review used GitHub contents and diffs, CI status and logs, repository permissions, release definitions, release metadata, and the audit ledger. The November entries record later frontend, Rust, and virtual desktop verification from the Linux workspace.

## Original merge record and CI snapshot

- **Merged:** #21 deep-link startup mirror / rapid repeats, #22 globally ordered LRC offset metadata; each passed JavaScript, three Rust platforms, and dependency audit on its reviewed PR head.
- **Open:** #20 playback races, #23 minimized startup hydration failure, #24 Help URL capability, #25 audit review/report; each must pass current-head CI and obtain the applicable independent and native reviews before merging.
- The latest combined `main` CI after #22 had not completed when this audit began. Passing PR checks is not equivalent to combined-main acceptance.
- The normal `.github/workflows/ci.yml` runs `pnpm verify` (TypeScript, Biome, Vitest, IPC contract, Vite build), Storybook, Knip, Rust fmt/test/check/Clippy on Linux/macOS/Windows, and production dependency audits. It does **not** run `pnpm verify:release`, signed installers, native desktop GUI smoke tests, or the release workflow.
- No public GitHub release was returned. `main` reported `protected:false` and no enforced required checks; this is a release-process defect even when CI is green.

## Original release-gate evidence matrix

| Gate | Evidence observed | Outcome |
|---|---|---|
| Original audit source coverage | 160 ledger findings; 61 FIXED_VERIFIED, 1 ALREADY_RESOLVED, 1 DUPLICATE | Historical evidence; requires latest-revision reconciliation |
| Open findings | 86 PENDING, 10 NATIVE_VALIDATION_REQUIRED, 1 DECISION_REQUIRED | **Not closed** |
| PR #21 / #22 CI | Five checks passed on both reviewed PR heads | **Pass for those changes** |
| Latest combined main CI | GitHub run queued/in progress at audit time | **Not yet established** |
| Full frontend release gate | `pnpm verify:release` is configured; no completed October run of that composite gate was verified | **Unverified** |
| Native Windows/macOS/Linux UX | No current post-remediation smoke run for actual device failures, tray, menus, file associations, playback or deep links | **Unverified** |
| Security posture | SEC-05–19 (except already closed findings) include permissions, path races, consent, logging, symlinks, outdated native dependencies, and CI action policy | **Release review required** |
| Distribution artifacts | No GitHub releases; July proof matrix reports no validated Developer ID + notarized or Authenticode-signed distribution | **Not proven** |
| Check enforcement | GitHub `main` unprotected, no required status checks | **Release process blocker** |
| Release automation | Tag-driven release.yml configures validation, packages and attestations; `gh release upload --clobber` remains in publish job | **Not exercised; rerun immutability risk** |

The July release-evidence file's local test counts and DMG proof **do not** validate the October code. Absence of published assets does not establish that signing credentials are unavailable: account secrets were not readable.

## Corrective stabilization continuation

The independently reviewed candidate set is #20 `afe4559`, #23 `87a0c59`, #24 `6c14bd7`, and this audit branch, integrated over `main` at `496fd54` in a separate local worktree. The combined frontend gate passes **384 tests in 89 files**, TypeScript, Biome, 116 IPC contracts, production build/bundle check, Storybook, Knip and release configuration. Four malformed Help/startup configuration mutations are correctly rejected.

#20 now invalidates queued adjacent requests after newer source interventions and suppresses stale command errors at the synchronous commit boundary. Fourteen test cases were added; the independent reviewer found and rechecked the queued-request and rejection-settlement defects. #23 adds five hydration/unmount/StrictMode cases. #24's exact main-only Help capability passed code and mutation review. See the companion remediation review for evidence and nonfatal warning details.

Local Rust verification was attempted and blocked by `cargo: command not found`. Neither native audio/OS tests nor signed package checks were performed. The composite `pnpm verify:release` is therefore **not passed**. Latest-head GitHub CI must complete before a code merge. Native acceptance remains outstanding even after merging code; no finding becomes FIXED_VERIFIED merely because its PR merges.

QA-18 is a decision about generated IPC bindings and the original missing tests. The earlier plan's phrase "coverage requirement" did not accurately identify that decision. A numeric coverage threshold would be a separate release-engineering choice.

The next implementation scope is security and data integrity: **SEC-05** must reject filesystem roots and the bare home directory in both grant creation and reauthorization, show the full import-folder path, and preserve exact-file Play once. **QA-29** must bound reads/writes, sync staged contents before replacement, and preserve recoverability if replacement fails, including Windows. **PB-20** must capture a fresh session before flushing through all native quit paths, without treating hide-to-tray as a quit. Existing broad grants or user files must not be silently revoked or rewritten while implementing those changes.

**Code merge record:** #24 (`6c14bd7`), #20 (`afe4559`) and #23 (`87a0c59`) each passed all five checks on their final heads and independent code review before merging. Source changes on `main` at `a3a8f5a` match the tested combined candidate for `src/`, `src-tauri/`, `scripts/`, package manifest and lockfile. Combined-main CI remains a separate check. Native desktop acceptance and release qualification remain open.

## November 29 remediation candidate

These changes were tested in the Linux cloud checkout based on `f9058f8`. The historical
dispositions below still describe the October baseline. Cross-platform acceptance and
independent review findings need to be recorded before updating the ledger's disposition counts.

| Findings | Candidate changes and evidence |
| --- | --- |
| SEC-05 | Native grant creation and reauthorization reject top-level roots, the bare home directory, and paths that cannot be stored losslessly. The POSIX check treats `/` as the root. Mounted folders remain eligible. Import consent retrieves the full folder path through main-window IPC and retains the file-open choice after a refused import. A second-instance file-open smoke test showed the consent prompt on Linux. |
| QA-29 | All fixed stores cap reads and serialized writes at 16 MiB. Staged writes are synced before replacement and a legacy Windows backup is readable when its primary is missing. Existing oversized files stay on disk and need manual recovery. Linux tests cover oversize and failed replacement. Windows still needs an acceptance check. |
| PB-20 | Ordinary native exits request a fresh hydrated session and wait for acknowledgement. A Linux window-manager Close on a virtual display wrote a fresh snapshot and exited. An early close before the renderer responded exercised the bounded fallback. macOS and Windows quit paths still need native acceptance. Tao's Windows session-end path bypasses the save request, so OS logout and shutdown still need a native solution. |
| SEC-06, SEC-14 | Track reveal uses the validated native file path. Playlist repair opens a fixed app-data folder and the raw renderer reveal permission is removed. Database deletes enforce stored library grants and folder boundaries. The unused path-rename IPC command was removed. |
| SEC-07 | Native online lyrics reads the persisted opt-in, and request errors omit the URL and track metadata. Renderer settings writes are ordered before automatic lookup. Tests exercised opt-in and local-only behavior without contacting LRCLIB. |
| SEC-09, SEC-19 | Linux media artwork uses private temporary files with cleanup on replacement, clearing, and exit. Both app webviews have an app-document navigation guard. The Linux plugin tests and app-origin tests passed. |
| PB-23 | A paused crossfade keeps its mix until resume. Completion promotes the incoming track at full volume and emits one transition, including when the outgoing track ends early. Tests use idle sinks and deterministic elapsed times. |
| LD-11, FE-34, FE-37, FE-39, FE-44 | Corrected library and settings labels, added keyboard-operable collapsed player controls, and added Browse Library to both empty queue themes. |
| SEC-18, QA-19, QA-20, QA-21, QA-23 | CI pins actions, uses read-only permissions, caches Rust, and reports frontend coverage. Both Linux release jobs run Rust tests. Reruns preserve existing release assets. The vendored media patches are recorded. Coverage thresholds and GitHub workflow execution remain open. |
| SEC-17 | Upgraded rusqlite to 0.43 and the bundled SQLite to 3.54.1. RustSec also drove compatible lockfile updates for cookie, quinn-udp, rustls-webpki, url, and webpki-roots. The configured audit gate passes with 18 RustSec warnings, including the glib dependency still required by Tauri's Linux GTK stack. |
| GHSA-mrhx-c7xc-m3w5 | The production dependency audit found an advisory on Zod 4.3.6. The candidate raises the minimum to 4.6.6, updates the locked production and tooling references, and passes the JavaScript production audit. |

The final Linux run of `pnpm verify:release` passed 396 frontend tests, 160 application Rust
tests, the IPC and release configuration checks, the production and Storybook builds, Knip,
Rust formatting, and strict Clippy. Coverage measured 47.08% of frontend lines.

The release decision remains **NO-GO**. Remaining implementation includes native playback
command ordering, editor preview ownership, native traversal evidence for scan reconciliation,
and the rest of the open data-integrity and product work. The original release matrix still
requires desktop evidence on macOS, Windows, and Linux with real audio devices, signing and
installer verification, and repository-side enforcement.

## November 30 remediation candidate

This continuation uses the same Linux checkout based on `f9058f8`.

| Findings | Candidate changes and evidence |
| --- | --- |
| SEC-08 | The mini player sends typed playback and window intents to main through a dedicated command. The resolved capability test confirms the mini player has no general event-emission permission. A native Linux smoke test with a virtual display and ALSA null output confirmed snapshots, play and pause, a seek while paused, and Show Main focus transfer. |
| SEC-13, PB-33 | Rust owns bounded, single-use traversal evidence valid for 30 minutes. Cancellation, supersession, expiry, and changes to the granted folder block pending commits. Cached rows are purged only after complete traversal and a fresh path absence check. Folder reconciliation compares the stored path prefix case-sensitively. |
| SEC-16 | Renderer diagnostics redact path-like values. The native application log targets and `startup-error.log` redact the home-directory prefix. |
| PB-16, PB-17 | Reorder updates positions in a transaction, preserves entry metadata, and rejects stale orders. Add, remove, and reorder reuse the same request ID on retry. Rust holds the last 256 successful operations in memory. The UI fetches current data after a mutation or replay. |
| LD-14 | Settings hydration validates fields independently and treats unversioned data as legacy for the online-lyrics opt-in. Native grant sync waits for hydration before updating the cached roots. The app displays a save failure even when it occurred before the toast listener mounted. |
| PB-24, PB-25 | A paused seek or device recovery starts with the replacement sink paused. Consecutive queued seeks can share one source restart. The decoder skips other tracks' packets. The Linux virtual-output smoke test confirmed that both windows show the new position and stay paused. Physical audio acceptance remains open. |

Release checks passed in Linux, with the frontend portion rerun after the final mini-player fix.
The final runs passed 410 frontend tests, 115 IPC contracts, the production and Storybook builds,
Knip, release configuration, 175 Rust tests, Rust formatting, `cargo check`, and strict Clippy.
The dependency audit passed with 18 allowed RustSec warnings.

### Playback ordering and editor continuation

- **LD-04, PB-28** The main renderer serializes source requests and transport actions. A newer
  direct Play or Stop supersedes earlier queued requests before they reach native playback.
  Accepted actions update the renderer before the next request. Stop advances the generation,
  and gapless handoffs commit on the audio command thread. Queue edits are checked both when
  dispatching automatic playback and when matching the entry that actually started.
- **LD-04** The lyrics editor selects the edited track as the active source, preserving the queue.
  Timing controls use the edited file as their seek target, including at the native command boundary.
  The metadata editor now uses the full available window width so the Lyrics tab stays reachable.
- A native Linux smoke test on a virtual display with ALSA null output processed two quick Next
  clicks on a three-track queue. The player and persisted session showed track three at index two.
  Playing track one from the lyrics editor updated the active source. Pausing and then seeking
  persisted the new position with playback paused and the three original queue entries intact.

The Linux release checks passed with 419 frontend tests, 176 Rust tests, and 115 IPC contracts.
The final frontend run after the editor width fix passed TypeScript, Biome, both builds, and Knip.
The native code passed Rust formatting, strict Clippy, and `cargo check`.

### Decoder startup acknowledgement

- Play and crossfade now acknowledge after the audio thread decodes an initial playable buffer and
  installs the new sink. A startup failure preserves the previous source. Automatic advance skips
  rejected files and stops on shared output or IPC failures.
- The renderer commits a confirmed crossfade in the transport queue before processing Next. Rust
  checks the outgoing generation and paused state before starting a crossfade. Gapless preloads
  also check for playable samples before appending a source.
- A Linux smoke test with a virtual display and ALSA null output attempted a header-only WAV while
  a valid track was playing. The valid track kept its queue index and its position kept advancing.

`pnpm verify:release` passed with 423 frontend tests, 177 Rust tests, 115 IPC checks, both builds,
and strict Clippy. A separate `cargo check --locked` also passed.

### Filesystem safety and external playback links

- Moves, renames, rollback moves, and recoverable Trash restores use filesystem operations that
  refuse occupied targets. The collision regression covers same-volume moves and the copy path
  used across volumes. Filesystems that reject the no-replace rename flag can use a hard link
  where supported. A move preserves the copy and any Trash recovery record if source removal
  fails. Staged writers hold the reserved file open while writing and syncing.
- Playback, crossfade, gapless preload, seeks, and output recovery use the checked native path.
  Metadata and artwork reads also use the checked path while preserving the track ID. Tag updates
  parse and modify the same staged copy. Linux and macOS open path components relative to directory
  handles, including search-only directories. Windows verifies the opened file's path. The
  platform filesystem helpers type-checked for Windows x64 and macOS arm64.
- External play links prompt with the linked track's name. A running Linux instance received the
  same link twice. Cancel preserved existing playback, and Play switched to the linked track.
  The listener retains links received during startup and handles a mirrored launch only once.
  Existing public IDs still resolve, so per-install ID migration remains open.
- The Linux desktop entry advertises Tarab's audio types and accepts both file and `tarab:` URL
  arguments. The Rust launch handler accepts local file URLs alongside native paths.

`pnpm verify:release` passed with 426 frontend tests, 183 Rust tests, 115 IPC contracts, both builds,
and strict Clippy. `cargo check --locked` passed, and the dependency audit had 18 allowed RustSec
warnings. A Linux test across distinct mounts verified that a move preserved an occupied target
and succeeded after the target was cleared.

The final Linux x64 Debian package launched in a clean profile with networking disabled. Its
desktop entry opened a WAV by file URL. Play once started playback on a virtual ALSA device
without saving a library grant. A second desktop launch delivered a Tarab search link, and
closing the window saved the playback session. The x64 AppImage also opened offline in
extract-and-run mode and saved its session on close. Tauri generated an absolute `.DirIcon`
link. The local AppImage was repacked with a relative link and retested. Those November
artifacts required glibc 2.39. The December continuation records the subsequent baseline build.

The release decision remains **NO-GO**. Rapid crossfade, gapless, and device transitions still
need real-device acceptance. Windows filesystem mutations still use path names for parent
traversal, and the hard-link fallback needs testing on a network filesystem. Windows shutdown
persistence, macOS and Windows desktop behavior, signed installers, GitHub branch protection,
and the product backlog remain open.

### December 1 continuation

- The Linux release jobs repair an AppImage icon link that points outside its archive before
  uploading the package. The repair reuses the bundle's runtime and Tauri's existing package
  tools. Linux x64 checks exercised both tool paths, confirmed that a valid archive stayed
  byte-for-byte intact, and started the repaired executables offline in clean profiles.
  The workflow's new smoke test passed locally for the AppImage and Debian executable.
- Windows exits without a successful renderer save now attempt to checkpoint the position of
  the active or paused track, if that track matches the existing saved session. The fallback
  preserves the saved queue and allows pending renderer writes to finish. Windows logout,
  shutdown, and restart tests still need a native runner and an audio device.
- The watcher reports changed and removed paths using the configured folder spelling, including
  for folders reached through a symlink. It still registers each watch against the resolved path.
- A Linux package run migrated a synthetic legacy `music-player` directory and retained its data,
  saved volume, shuffle, and repeat preferences.

Linux `pnpm verify:release` and `cargo check --locked` passed with 427 frontend tests, 187 Rust
tests, 115 IPC contracts, the production and Storybook builds, and strict Clippy.

The x64 release executable built on Ubuntu 22.04 with the pinned Node and Rust toolchains. Its
highest required glibc symbol version is 2.34. The Debian package now declares `libasound2` and
`xdg-utils` explicitly. Both the installed Debian package and the repaired AppImage passed
clean-profile startup and session saving in offline Ubuntu 22.04 and Debian 12 containers.
The final Debian package also passed Play once, search-link delivery, and legacy data migration
on the offline virtual desktop.
ARM64, hosted release workflow execution, and physical devices remain unverified.

## Priority and execution plan

The original Claude workflow is preserved: one tracked finding or tightly coupled root-cause group per branch/PR, no unrelated refactors, traceable G1 (failing regression before + passing after), G2 (targeted and full checks), G3 (independent adversarial review), and native OS check when required. Keep the `main` branch out of release until the last acceptance gate.

1. **Stabilize newest corrective PRs.** Resolve every CI failure at its latest SHA. Complete independent review of #20 (which still does not serialize all native source changes), and review/real-device checks for #23/#24; update the ledger only with observed evidence. Merge proven small PRs, rerun combined `main` CI and avoid racing a release tag.
2. **Close security/data-loss blockers before cosmetic work.** Start with SEC-05/06/07/08/09/12/13/14/15/16/17/18/19; PB-20 quit-state flushing, PB-16/17 retry/order integrity, LD-14 setting writes, QA-29 fixed-store atomicity/limits. Verify authority at native command boundaries and with malicious/path-race fixtures, not only frontend mocks. Require explicit product decisions for consent-sensitive behavior.
3. **Complete playback correctness and coordinator design.** Finish LD-04 editor preview source ownership and global source-action ordering, reconcile PB-28, then PB-21/22/23/24/25/26/32; test crossfade and gapless with rapid seek, device-switch, stop and queue transitions. Native smoke on available macOS/Windows/Linux audio devices required.
4. **Reconcile merged-but-pending results.** Evidence-based retest for FE-08/16/17/18/22/26/30, PB-27/29, QA-10/11/13, FE-42, SEC-03. Treat partial shared-theme architecture (FE-18) as open. Update PR references that still say draft after merges.
5. **Address UX, architecture, performance, and reliability backlog.** Complete all other `PENDING` rows listed below in severity and audit order; group only related tests and changes. Preserve the Tauri/React architecture and project-specific UX design documents.
6. **Native validation matrix.** Resolve all 10 `NATIVE_VALIDATION_REQUIRED` rows: macOS hidden playback/autostart/menu/permission, Windows output loss/SMTC/artwork/path canonicalization, Linux window menus, and real signing isolation. Record OS version and observed outcomes, never infer hardware success from CI compilation.
7. **Formal test and release engineering.** Resolve QA-18 generated Rust/TypeScript IPC binding and missing-test decisions; agree any numeric coverage threshold separately, then add CI enforcement, current release security action pinning and minimal permissions, eliminate `--clobber`-style nondeterministic publication, exercise `pnpm verify:release`/native smoke gates, require protected branch checks and reviewed releases.
8. **Release candidate only after closure.** Validate signed/notarized macOS DMG, Authenticode-signed Windows installers, x64/arm64 Linux packages, reproducible checked checksums and attestations, clean install/upgrade/file associations/offline startup on all supported hosts. Do not auto-tag or publish until these gates pass and release authorization is explicit.

## October baseline — 97 outstanding items

This list records the original October dispositions. Sixteen pending rows already pointed to merged or drafted remediation commits. The November candidate sections above record subsequent changes and verification.

### NATIVE VALIDATION REQUIRED (10)

#### P1 — 1 findings

| ID | Original finding | Ledger follow-up |
|---|---|---|
| PB-03 | Hidden or tray window may have its renderer suspended, and the renderer owns queue advance | #2; PASS / PASS / PASS |

#### P2 — 8 findings

| ID | Original finding | Ledger follow-up |
|---|---|---|
| PB-13 | No handling of output-device loss or system default-device changes | #4; G1 pass (unit) / G2 pass / G3 approve after fixes, re-review pending |
| AR-12 | Windows runs two media-control (SMTC) integrations; one bypasses the renderer and emits events nobody listens to | #4; G1 pass / G2 pass (Windows CI compiles) / G3 approve |
| AR-07 | Audio thread exits permanently if no output device exists at startup | #2; PASS / PASS / PASS |
| LD-06 | Database initialization failure exits silently with no user-visible message | #6; G1 pass (unit) / G2 pass / G3 approve (after 2 objections) |
| QA-05 | Cover art over the `cover-art://` custom protocol likely fails on Windows, falling back to slower IPC | #6; G1 pass (unit) / G2 pass / G3 approve |
| QA-06 | Windows canonical paths keep the `\\?\` prefix | #6; G1 pass (unit) / G2 pass / G3 approve after 1 objection |
| AR-13 | Linux applies the full app menu to every window, including the 320x92 mini player | #6; G1 n/a (platform) / G2 pass / G3 approve |
| SEC-04 | Release signing secrets are readable by dependency install and build scripts | #8; G1 pass (config check) / G2 pass / G3 approve |

#### P3 — 1 findings

| ID | Original finding | Ledger follow-up |
|---|---|---|
| AR-26 | macOS builds two app menus; label updates go to the replaced one | #6; G1 n/a (platform) / G2 pass (macOS via CI) / G3 approve |


### DECISION REQUIRED (1)

#### P2 — 1 findings

| ID | Original finding | Ledger follow-up |
|---|---|---|
| QA-18 | Critical paths have no tests, and existing tests encode the wrong IPC payload | #9; G1 pass / G2 pass / G3 pending |


### PENDING (86)

#### P2 — 7 findings

| ID | Original finding | Ledger follow-up |
|---|---|---|
| FE-16 | Five separate volume implementations behave differently | #11; - |
| FE-17 | The neobrutalism full player is dark blurred glass | #11; - |
| FE-18 | Parallel liquid and neo component trees diverge in behavior, not only appearance | #11; - |
| FE-26 | Playlists view: no virtualization, raw type names, no per-track play | #11; - |
| FE-30 | Home and library styling contradicts the documented design language | #11; - |
| FE-22 | No RTL or bidirectional text handling for Arabic metadata and lyrics | #11; - |
| FE-08 | Liquid icon-rail mode has no window drag region; the liquid album view has no Back button | #11; - |

#### P3 — 79 findings

| ID | Original finding | Ledger follow-up |
|---|---|---|
| PB-21 | Playback speed changes pitch | - |
| PB-23 | Pausing during a crossfade lets the fade finish while paused | - |
| PB-24 | Seek while paused may briefly play audio; seek events carry no generation; every seek reopens the file | - |
| PB-25 | Decoder does not filter packets by track ID | - |
| PB-26 | Scanner accepts formats the decoder cannot play; Opus is not scanned | - |
| PB-32 | Volume booster hard-clips and is not persisted | - |
| LD-04 | `PlaybackCoordinator` contract is only partly enforced: generation setter is not monotonic and editor preview bypasses the current track | #19; partial G1 test / G2 - / G3 - |
| PB-28 | Two quick Next presses advance only one track | #17; G1 tests added / G2 - / G3 - |
| PB-29 | Removing the playing track from the queue makes Next skip a track | #12; G1 tests added / G2 CI pass / G3 - |
| PB-20 | Quit and window close do not save the latest state | - |
| PB-16 | Playlist reorder resets every entry's added date and rewrites the whole list from client state | - |
| PB-17 | Playlist mutation IDs never protect an actual retry | - |
| PB-27 | LRC parser edge cases | #11; G1 tests added / G2 CI pass / G3 - |
| PB-33 | Folder reconcile prefix match is case-insensitive | - |
| PB-19 | Watch events use canonical paths but are matched against folders as configured | - |
| AR-21 | Schema and index issues | - |
| AR-22 | Deep-link track resolution hashes every row | - |
| AR-34 | Shuffle-all and aggregates pull whole-library payloads into JavaScript | - |
| AR-35 | Smart-shuffle de-clustering is roughly quadratic in the worst case | - |
| LD-07 | Genre is editable in the tag editor but absent from the library schema | - |
| QA-04 | Legacy `music-player` data may not migrate on Linux | - |
| LD-19 | Backend diagnostics go to stderr instead of the configured log plugin | - |
| AR-32 | Hidden mini-player webview is created at startup even though the feature is off by default | - |
| QA-10 | Help > README menu item is broken | #13; G1 tests added / G2 - / G3 - |
| QA-11 | Autostart `--minimized` flag is never read | #15; G1 tests added / G2 - / G3 - |
| QA-13 | The same deep link clicked twice in one session does nothing the second time | #16; G1 tests added / G2 - / G3 - |
| QA-14 | "Play once" authority is consumed when playback starts, so artwork, palette and preload for that file fail | - |
| SEC-10 | macOS media plugin never releases its Objective-C objects and has no autorelease pool | - |
| LD-11 | Copy and pluralization defects | - |
| FE-34 | Hard-coded "TARAB V1.1" overlaps the neo Settings title | - |
| FE-35 | Command palette is limited and shows Mac-only glyphs everywhere | - |
| FE-36 | No keyboard-shortcut reference; Up/Down silently change volume | - |
| FE-38 | Desktop mini window seek target is 4 px tall and ignores the theme | - |
| FE-39 | "Lyric size" is labelled in px but is a 1 to 100 scale | - |
| FE-40 | Neo Home copy is jargon-heavy and its cards move despite the neo spec | - |
| FE-44 | Queue empty state has no call to action | - |
| FE-45 | Heavy stacked `backdrop-filter` in the liquid theme | - |
| LD-14 | Settings persistence skips validation on the current version and swallows write failures | - |
| FE-46 | Two settings behave inconsistently with their defaults or lifecycle | - |
| FE-37 | Collapsed pill player is not keyboard-operable and is mispositioned | - |
| FE-41 | Virtualized lists lack list semantics; queue drag-and-drop sees only rendered rows | - |
| FE-42 | `SmoothTimeProvider` runs a requestAnimationFrame loop even when paused or unused | #14; G1 tests added / G2 - / G3 - |
| AR-20 | A single `Mutex<Connection>` serializes every read behind long write transactions | - |
| AR-30 | Initial bundle is about 955 KB of JavaScript (292 KB gzip) and the size check has no byte budget | - |
| AR-31 | Redundant UI dependencies | - |
| AR-33 | `App.tsx` is a god component; large view files carry most of the complexity | - |
| AR-36 | Errors are untyped strings and behavior depends on message text | - |
| AR-25 | Dead code, dead dependencies and unused IPC surface | - |
| AR-28 | Image cache: dead in-memory LRU, mtime-based "LRU", possible size underflow, renderer-only enforcement | - |
| AR-29 | Waveform cache is keyed by path, unbounded on disk, and goes stale after edits | - |
| PB-22 | `rubato` dependency unused; sample-rate conversion uses rodio's linear converter | - |
| AR-37 | Minor reliability items | - |
| SEC-03 | Waveform generator sizes a buffer from an unvalidated sample rate | #18; G1 tests added / G2 - / G3 - |
| SEC-05 | Library grants accept `/` or the home folder; "Import folder" grants the launched file's parent with only a base-name prompt | - |
| SEC-06 | `opener:allow-reveal-item-in-dir` has no path scope | - |
| SEC-07 | The online-lyrics opt-in is enforced only in the renderer, and request errors carry metadata | - |
| SEC-08 | The mini window may emit any event name to the main window | - |
| SEC-09 | Linux media plugin writes artwork to a fixed `/tmp` path following symlinks | - |
| SEC-12 | Several commands check one path and then operate on another (time-of-check to time-of-use) | - |
| SEC-13 | Reconcile deletes rows based on renderer-reported traversal completeness | - |
| SEC-14 | `db_rename_track_path` and `db_delete_tracks*` perform no library-root check | - |
| SEC-15 | `tarab://open/play` starts playback without confirmation and IDs are unsalted path hashes | - |
| SEC-16 | Full file paths reach persisted logs unredacted | - |
| SEC-17 | Bundled SQLite (rusqlite 0.31 / libsqlite3-sys 0.28) and glib 0.18 are behind upstream advisories | - |
| SEC-18 | CI workflow uses mutable action tags and default token permissions | - |
| SEC-19 | No navigation guard on the webviews | - |
| QA-12 | Tag editor cover picker only accepts images inside a library root, and writes WebP covers with a JPEG MIME type | - |
| QA-17 | A delete test exercises a test-only helper instead of the shipped command path | - |
| QA-29 | `fixed_store` writes without fsync and has no size limit | - |
| QA-19 | No coverage thresholds; coverage not run in CI; Linux release jobs run no Rust tests | - |
| QA-20 | CI has no Rust cache, runs a redundant `cargo check`, and installs the legacy appindicator package | - |
| QA-21 | Release re-runs use `gh release upload --clobber` | - |
| QA-22 | The repository's knip configuration disables the rules that would find dead code | - |
| FE-32 | Dead UI code and unused CSS | - |
| FE-33 | Duplicated and conflicting CSS | - |
| QA-30 | Visual baselines are orphaned and Storybook coverage is thin | - |
| QA-23 | Vendored `tauri-plugin-media` has no patch record | - |
| QA-24 | Dependency weight and duplicate versions | - |
| QA-25 | Documentation drift | - |


## Release decision and exit criteria

**NO-GO** until current-head CI on every approved change and combined `main` is green; all release-blocking correctness/security findings are resolved or explicitly risk-accepted by the owner; native tests recorded across supported platforms; `pnpm verify:release` and all relevant release workflow jobs pass; protected-branch checks exist; and signed release artifacts/checksums/attestations are verified. The remaining P3 design/copy/performance decisions may be deferred **only** after review establishes they do not undermine safety, function, release promises, or accessibility.

No tests, signed builds, release tags, secret configuration changes, native smoke tests, or independent adversarial approvals are claimed as performed by this report.
