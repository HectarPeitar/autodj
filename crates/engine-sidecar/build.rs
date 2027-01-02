fn main() {
    // Windows gives the main thread 1 MB of stack; starting openDJ's AudioEngine
    // needs more, as in openDJ's own app build script.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let flag = match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => "/STACK:8388608",
            _ => "-Wl,--stack,8388608",
        };
        println!("cargo:rustc-link-arg-bin=autodj-engine-sidecar={flag}");
    }
}
