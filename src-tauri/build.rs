fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().plugin(
        "mini-player",
        tauri_build::InlinedPlugin::new().commands(&["send_intent"]),
    ))
    .expect("failed to build Tauri application");
}
