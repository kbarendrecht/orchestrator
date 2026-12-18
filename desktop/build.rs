fn main() {
    tauri_build::build();
    // The system audio tap (`src/voice.rs`) calls CoreAudio functions that arrived
    // in macOS 14.2. Linked strongly, dyld refuses to start the app at all on an
    // older macOS, recording or not; weak, they are null there and the tap checks
    // the version before it calls one.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg-bins=-Wl,-weak_framework,CoreAudio");
    }
}
