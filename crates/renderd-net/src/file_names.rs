//! Safe names for received files.
//!
//! A [`FileHeader`](renderd_proto::FileHeader) name comes from the peer, so
//! the receiver never uses it as a path. [`sanitize_file_name`] turns it into
//! one plain file name that is valid on macOS, Linux and Windows, and
//! [`persist_unique`] moves a finished file into a folder under a name that
//! does not exist yet, so a transfer never replaces a file.

use std::io;
use std::path::{Path, PathBuf};

/// Longest name [`sanitize_file_name`] returns, in bytes.
pub const MAX_FILE_NAME_BYTES: usize = 200;

/// Name used when nothing usable is left of the peer's name.
const FALLBACK_NAME: &str = "file";

/// Longest extension, dot included, that is kept when a name is shortened.
const MAX_EXTENSION_BYTES: usize = 32;

/// How many numbered names [`reserve_unique`] tries before it gives up.
const MAX_UNIQUE_ATTEMPTS: u32 = 10_000;

/// Characters Windows does not allow in a file name, and the two separators.
fn is_forbidden(c: char) -> bool {
    matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        // Bidirectional overrides can make "exe.txt" show as "txt.exe".
        || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        || c.is_control()
}

/// Whether `name` is a device name on Windows (`CON`, `NUL`, `COM1`, ...),
/// with or without an extension.
fn is_windows_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    let upper = stem.to_ascii_uppercase();
    match upper.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" => true,
        _ => {
            let bytes = upper.as_bytes();
            bytes.len() == 4
                && (upper.starts_with("COM") || upper.starts_with("LPT"))
                && (b'1'..=b'9').contains(&bytes[3])
        }
    }
}

/// Splits `name` into stem and extension (dot included). A leading dot does
/// not start an extension.
fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(idx) if idx > 0 => name.split_at(idx),
        _ => (name, ""),
    }
}

/// The longest prefix of `s` that fits in `max` bytes and ends on a char
/// boundary.
fn truncate_to(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Removes what Windows and Finder trim or hide: leading dots and trailing
/// dots and spaces.
fn trim_name(name: &str) -> &str {
    name.trim_start_matches('.').trim_end_matches(['.', ' '])
}

/// Shortens `name` to [`MAX_FILE_NAME_BYTES`], keeping a short extension.
fn fit(name: &str) -> String {
    if name.len() <= MAX_FILE_NAME_BYTES {
        return name.to_string();
    }
    let (stem, ext) = split_extension(name);
    if ext.len() > MAX_EXTENSION_BYTES {
        return trim_name(truncate_to(name, MAX_FILE_NAME_BYTES)).to_string();
    }
    let stem = trim_name(truncate_to(stem, MAX_FILE_NAME_BYTES - ext.len()));
    if stem.is_empty() {
        return FALLBACK_NAME.to_string();
    }
    format!("{stem}{ext}")
}

/// Turns a file name from the peer into one safe file name.
///
/// Keeps only the last path component (`/` and `\` both separate), drops
/// control characters, characters Windows forbids and bidirectional
/// overrides, trims leading dots and trailing dots and spaces, puts `_` in
/// front of Windows device names, and shortens the result to
/// [`MAX_FILE_NAME_BYTES`] while keeping the extension. Returns `"file"` when
/// nothing usable is left, so the result is never empty, `.` or `..`, and
/// never names a hidden file.
#[must_use]
pub fn sanitize_file_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or("");
    if last == "." || last == ".." {
        return FALLBACK_NAME.to_string();
    }
    let cleaned: String = last.chars().filter(|&c| !is_forbidden(c)).collect();
    let trimmed = trim_name(&cleaned);
    if trimmed.is_empty() {
        return FALLBACK_NAME.to_string();
    }
    let fitted = fit(trimmed);
    if is_windows_reserved(&fitted) {
        fit(&format!("_{fitted}"))
    } else {
        fitted
    }
}

/// `name` with ` (n)` before its extension, or `name` itself for 0.
#[must_use]
pub fn numbered_name(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_string();
    }
    let (stem, ext) = split_extension(name);
    format!("{stem} ({n}){ext}")
}

/// Creates an empty file in `dir` named `name`, or `name (1)`, `name (2)`,
/// ... for the first of these that does not exist, and returns its path.
///
/// The file is created with create-new semantics, so two transfers never get
/// the same name and an existing file is never opened.
pub async fn reserve_unique(dir: &Path, name: &str) -> io::Result<PathBuf> {
    for n in 0..MAX_UNIQUE_ATTEMPTS {
        let candidate = dir.join(numbered_name(name, n));
        match tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
            .await
        {
            Ok(_) => return Ok(candidate),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("{MAX_UNIQUE_ATTEMPTS} files named like {name:?} already exist"),
    ))
}

/// Moves `from` into `dir` under `name`, or a numbered form of it, without
/// replacing any file, and returns the new path.
///
/// `from` and `dir` must be on the same file system.
pub async fn persist_unique(from: &Path, dir: &Path, name: &str) -> io::Result<PathBuf> {
    let dest = reserve_unique(dir, name).await?;
    if let Err(e) = tokio::fs::rename(from, &dest).await {
        let _ = tokio::fs::remove_file(&dest).await;
        return Err(e);
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_plain_names_are_kept() {
        assert_eq!(sanitize_file_name("notes.txt"), "notes.txt");
        assert_eq!(sanitize_file_name("archive.tar.gz"), "archive.tar.gz");
        assert_eq!(sanitize_file_name("my file (2).pdf"), "my file (2).pdf");
    }

    #[test]
    fn test_paths_keep_only_the_last_component() {
        assert_eq!(sanitize_file_name("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_file_name("..\\..\\Windows\\win.ini"), "win.ini");
        assert_eq!(sanitize_file_name("/abs/path/a.txt"), "a.txt");
        assert_eq!(sanitize_file_name("C:\\Users\\x\\b.txt"), "b.txt");
        assert_eq!(sanitize_file_name("dir/"), "file");
        assert_eq!(sanitize_file_name("dir\\"), "file");
        assert_eq!(sanitize_file_name("a/.."), "file");
        assert_eq!(sanitize_file_name("a\\."), "file");
    }

    #[test]
    fn test_dot_names_and_empty_fall_back() {
        assert_eq!(sanitize_file_name(""), "file");
        assert_eq!(sanitize_file_name("."), "file");
        assert_eq!(sanitize_file_name(".."), "file");
        assert_eq!(sanitize_file_name("..."), "file");
        assert_eq!(sanitize_file_name("   "), "file");
        assert_eq!(sanitize_file_name("..<>"), "file");
        assert_eq!(sanitize_file_name("\u{0}\u{1}"), "file");
    }

    #[test]
    fn test_hidden_and_trailing_characters_are_trimmed() {
        assert_eq!(sanitize_file_name(".bashrc"), "bashrc");
        assert_eq!(sanitize_file_name("...hidden.txt"), "hidden.txt");
        assert_eq!(sanitize_file_name("name.txt. . "), "name.txt");
        assert_eq!(sanitize_file_name("name   "), "name");
    }

    #[test]
    fn test_forbidden_and_control_characters_are_removed() {
        assert_eq!(sanitize_file_name("a<b>c:d\"e|f?g*h.txt"), "abcdefgh.txt");
        assert_eq!(sanitize_file_name("tab\there\nnew.txt"), "tabherenew.txt");
        assert_eq!(sanitize_file_name("del\u{7f}.txt"), "del.txt");
        assert_eq!(sanitize_file_name("c1\u{85}.txt"), "c1.txt");
        // "invoice\u{202E}fdp.exe" shows as "invoiceexe.pdf".
        assert_eq!(
            sanitize_file_name("invoice\u{202E}fdp.exe"),
            "invoicefdp.exe"
        );
        assert_eq!(sanitize_file_name("a\u{2066}b\u{2069}.txt"), "ab.txt");
    }

    #[test]
    fn test_windows_device_names_get_a_prefix() {
        for name in ["CON", "prn", "Aux", "nul", "COM1", "com9", "LPT1", "lpt9"] {
            assert_eq!(sanitize_file_name(name), format!("_{name}"));
        }
        assert_eq!(sanitize_file_name("con.txt"), "_con.txt");
        assert_eq!(sanitize_file_name("NUL.tar.gz"), "_NUL.tar.gz");
        assert_eq!(sanitize_file_name("CON .txt"), "_CON .txt");
        assert_eq!(sanitize_file_name("dir/aux"), "_aux");
        // Not device names.
        for name in ["COM0", "COM10", "LPT", "CONSOLE", "nul_", "xcon.txt"] {
            assert_eq!(sanitize_file_name(name), name);
        }
    }

    #[test]
    fn test_unicode_is_kept() {
        assert_eq!(sanitize_file_name("résumé.pdf"), "résumé.pdf");
        assert_eq!(
            sanitize_file_name("日本語のファイル.txt"),
            "日本語のファイル.txt"
        );
        assert_eq!(sanitize_file_name("🎉 party.png"), "🎉 party.png");
    }

    #[test]
    fn test_long_names_are_cut_on_a_char_boundary_keeping_the_extension() {
        let long = format!("{}.txt", "a".repeat(500));
        let out = sanitize_file_name(&long);
        assert_eq!(out.len(), MAX_FILE_NAME_BYTES);
        assert_eq!(&out[out.len() - 4..], ".txt");

        // 3-byte characters: the cut must not split one.
        let wide = format!("{}.jpeg", "日".repeat(200));
        let out = sanitize_file_name(&wide);
        assert!(out.len() <= MAX_FILE_NAME_BYTES);
        assert_eq!(&out[out.len() - 5..], ".jpeg");
        assert!(out.trim_end_matches(".jpeg").chars().all(|c| c == '日'));

        // An extension too long to keep is cut like the rest.
        let long_ext = format!("a.{}", "b".repeat(300));
        let out = sanitize_file_name(&long_ext);
        assert_eq!(out.len(), MAX_FILE_NAME_BYTES);
        assert!(out.starts_with("a.b"));

        // Cutting must not leave trailing spaces or dots.
        let spaced = format!("{}{}.txt", "a".repeat(195), " ".repeat(100));
        let out = sanitize_file_name(&spaced);
        assert_eq!(out, format!("{}.txt", "a".repeat(195)));
    }

    #[test]
    fn test_sanitized_names_are_always_safe() {
        let inputs = [
            "",
            "/",
            "\\",
            "../",
            "a/b\\c",
            ". .",
            "COM1.txt",
            "\u{202E}",
            &"x".repeat(1000),
            &format!("{}.{}", "é".repeat(150), "é".repeat(50)),
        ];
        for input in inputs {
            let out = sanitize_file_name(input);
            assert!(!out.is_empty(), "{input:?}");
            assert!(out.len() <= MAX_FILE_NAME_BYTES, "{input:?}");
            assert!(!out.starts_with('.'), "{input:?}");
            assert!(!out.ends_with(['.', ' ']), "{input:?}");
            assert!(!out.chars().any(is_forbidden), "{input:?}");
            assert!(!is_windows_reserved(&out), "{input:?}");
        }
    }

    #[test]
    fn test_numbered_names() {
        assert_eq!(numbered_name("a.txt", 0), "a.txt");
        assert_eq!(numbered_name("a.txt", 1), "a (1).txt");
        assert_eq!(numbered_name("a.tar.gz", 2), "a.tar (2).gz");
        assert_eq!(numbered_name("README", 3), "README (3)");
    }

    #[tokio::test]
    async fn test_reserve_unique_never_reuses_a_name() {
        let dir = tempfile::tempdir().unwrap();
        let first = reserve_unique(dir.path(), "a.txt").await.unwrap();
        let second = reserve_unique(dir.path(), "a.txt").await.unwrap();
        let third = reserve_unique(dir.path(), "a.txt").await.unwrap();
        assert_eq!(first, dir.path().join("a.txt"));
        assert_eq!(second, dir.path().join("a (1).txt"));
        assert_eq!(third, dir.path().join("a (2).txt"));
    }

    #[tokio::test]
    async fn test_persist_unique_does_not_replace_a_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"old").unwrap();
        let part = dir.path().join(".a.txt.part");
        std::fs::write(&part, b"new").unwrap();

        let dest = persist_unique(&part, dir.path(), "a.txt").await.unwrap();
        assert_eq!(dest, dir.path().join("a (1).txt"));
        assert_eq!(std::fs::read(dir.path().join("a.txt")).unwrap(), b"old");
        assert_eq!(std::fs::read(&dest).unwrap(), b"new");
        assert!(!part.exists());
    }

    #[tokio::test]
    async fn test_persist_unique_cleans_up_when_the_move_fails() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.part");
        assert!(persist_unique(&missing, dir.path(), "a.txt").await.is_err());
        assert!(!dir.path().join("a.txt").exists());
    }
}
