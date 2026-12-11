//! Sets `raw_capture` on the platforms whose host captures into plain
//! frames and encodes them with `FFmpeg`: Linux and Windows. macOS captures
//! `IOSurface`s and encodes with `VideoToolbox` instead.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(raw_capture)");
    // Cargo sets this for every build script; it is the target, not the host.
    #[allow(clippy::disallowed_methods)]
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if os == "linux" || os == "windows" {
        println!("cargo::rustc-cfg=raw_capture");
    }
}
