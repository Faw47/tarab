# Tarab patches to tauri-plugin-media

Tarab builds this local copy of [tauri-plugin-media 0.1.1](https://crates.io/crates/tauri-plugin-media/0.1.1) through the `[patch.crates-io]` entry in `src-tauri/Cargo.toml`. The published crate's SHA-256 is `12ec46ba7e1a03acbf9c43fbe360ce80577e8da208acd8680746d18c3bcdeaca`.

| Files | Local changes |
| --- | --- |
| `src/desktop.rs` | Recover from a poisoned controller lock by returning a media error. Event-handler registration reports the error through stderr. |
| `src/lib.rs` | Allows lints from the plugin's existing platform dependencies and platform stubs. Clears Linux media metadata on app exit to release the temporary artwork file. |
| `src/platform/macos.rs` | Tolerates absent MediaPlayer classes and centers. Uses typed Objective-C double conversion for duration, position, and rate, and retains playback state when updating status or position. |
| `src/platform/windows.rs` | Uses a non-panicking fallback timestamp for system media-control events if the system clock is before the Unix epoch. |
| `src/platform/linux.rs` | Uses explicit D-Bus variant types for property changes and MPRIS metadata, invokes `ListNames` through the public method-call API, and reads peer metadata as a property map. The local `Metadata` property getter returns an empty map. Track metadata is sent through `PropertiesChanged`. Raw artwork uses a private temporary file and an encoded file URL. The file lasts until the metadata is cleared or replaced. See `d2e3bc7` through `b652fdc` for the original D-Bus changes. |
| `rollup.config.js` | Formatting only. Tarab builds the Rust crate directly. |

When updating the crate, compare the new upstream source against the current vendored files before replacing them. Re-check controller initialization and media metadata on each supported OS and confirm that Linux clients can receive the metadata property changes.
