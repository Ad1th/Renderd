//! Links what a static FFmpeg depends on.
//!
//! With the `static` feature, ffmpeg-sys-next links libavcodec, libswscale
//! and libavutil from `FFMPEG_DIR` statically, but not the libraries those
//! depend on: libva, libva-drm and libdrm for VA-API, OpenH264 and the C++
//! runtime it is written in, libatomic. This asks pkg-config for the static
//! link line of the FFmpeg in `FFMPEG_DIR` and links each of them: OpenH264
//! and the compiler's runtime libraries statically, so the binary does not
//! need them installed, and the system libraries (libva, libdrm, libm)
//! dynamically.

// FFmpeg and OpenH264 are product names, as in the crate itself.
#![allow(clippy::doc_markdown)]

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

/// FFmpeg's own libraries, which ffmpeg-sys-next already links.
const FFMPEG_LIBS: [&str; 3] = ["avcodec", "swscale", "avutil"];

/// Runtime libraries that come with the C++ compiler rather than the
/// system, and so are linked statically from the compiler's directory.
const COMPILER_LIBS: [&str; 2] = ["stdc++", "atomic"];

fn main() {
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    let linux = env::var_os("CARGO_CFG_TARGET_OS").is_some_and(|os| os == "linux");
    if !linux || env::var_os("CARGO_FEATURE_STATIC").is_none() {
        return;
    }
    let Some(dir) = env::var_os("FFMPEG_DIR") else {
        panic!(
            "the static feature links the FFmpeg in FFMPEG_DIR; \
             build one with tools/ffmpeg-linux/build.sh <prefix>"
        );
    };
    let lib_dir = Path::new(&dir).join("lib");
    for lib in libraries(&static_link_line(&lib_dir)) {
        if lib_dir.join(format!("lib{lib}.a")).exists() {
            // Whole archive: rustc puts this crate's native libraries before
            // the ffmpeg-sys-next rlib that holds libavcodec, so a plain
            // archive is read before the objects that need it, and the
            // linker only finds its symbols when something else happened to
            // pull them in first.
            println!("cargo:rustc-link-lib=static:+whole-archive,-bundle={lib}");
        } else if COMPILER_LIBS.contains(&lib.as_str()) {
            link_from_compiler(&lib);
        } else {
            println!("cargo:rustc-link-lib=dylib={lib}");
        }
    }
}

/// `pkg-config --static --libs` for FFmpeg's libraries in `lib_dir`.
fn static_link_line(lib_dir: &Path) -> String {
    let pkgconfig = lib_dir.join("pkgconfig");
    let mut path = OsString::from(&pkgconfig);
    if let Some(rest) = env::var_os("PKG_CONFIG_PATH") {
        path.push(":");
        path.push(rest);
    }
    let program = env::var_os("PKG_CONFIG").unwrap_or_else(|| "pkg-config".into());
    let output = Command::new(program)
        .env("PKG_CONFIG_PATH", path)
        .args([
            "--static",
            "--libs",
            "libavcodec",
            "libswscale",
            "libavutil",
        ])
        .output()
        .expect("pkg-config could not be run");
    assert!(
        output.status.success(),
        "pkg-config found no FFmpeg in {}: {}",
        pkgconfig.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("pkg-config printed something other than UTF-8")
}

/// The libraries in a link line other than FFmpeg's own, in link order.
///
/// A library named twice keeps only its last place, which still comes
/// after everything that needs it.
fn libraries(link_line: &str) -> Vec<String> {
    let mut libs: Vec<String> = Vec::new();
    for flag in link_line.split_whitespace() {
        if let Some(dir) = flag.strip_prefix("-L") {
            println!("cargo:rustc-link-search=native={dir}");
            continue;
        }
        let lib = match flag {
            "-pthread" => "pthread",
            _ => match flag.strip_prefix("-l") {
                Some(lib) => lib,
                None => continue,
            },
        };
        if FFMPEG_LIBS.contains(&lib) {
            continue;
        }
        libs.retain(|seen| seen != lib);
        libs.push(lib.to_string());
    }
    libs
}

/// Links `lib` statically from the C++ compiler's own directory, where its
/// static archive lives, or dynamically if there is none.
fn link_from_compiler(lib: &str) {
    let cxx = env::var_os("CXX").unwrap_or_else(|| "c++".into());
    let archive = Command::new(cxx)
        .arg(format!("-print-file-name=lib{lib}.a"))
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|path| PathBuf::from(path.trim()))
        .filter(|path| path.is_absolute() && path.exists());
    match archive.as_deref().and_then(Path::parent) {
        Some(dir) => {
            println!("cargo:rustc-link-search=native={}", dir.display());
            println!("cargo:rustc-link-lib=static:-bundle={lib}");
        }
        // No static archive: the binary needs the shared library installed.
        None => println!("cargo:rustc-link-lib=dylib={lib}"),
    }
}
