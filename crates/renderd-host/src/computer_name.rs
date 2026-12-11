//! The name people gave this computer, for viewers to show in their list.

/// Longest name put in the mDNS TXT record, in characters.
const MAX_CHARS: usize = 48;

/// The computer's name, such as `Studio Mac`, cleaned for a TXT
/// record. `None` when the system does not say.
pub fn computer_name() -> Option<String> {
    clean(&raw_name()?)
}

/// Keeps printable characters, trims, and caps the length.
fn clean(raw: &str) -> Option<String> {
    let name: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_CHARS)
        .collect();
    let name = name.trim().to_string();
    (!name.is_empty()).then_some(name)
}

#[cfg(target_os = "macos")]
fn raw_name() -> Option<String> {
    let output = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(target_os = "windows")]
fn raw_name() -> Option<String> {
    std::env::var_os("COMPUTERNAME").map(|name| name.to_string_lossy().into_owned())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn raw_name() -> Option<String> {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .or_else(|| std::fs::read_to_string("/proc/sys/kernel/hostname").ok())
}

#[cfg(test)]
mod tests {
    use super::clean;

    #[test]
    fn names_are_trimmed_capped_and_never_empty() {
        assert_eq!(clean("  Studio Mac\n"), Some("Studio Mac".to_string()));
        assert_eq!(clean("\n\t"), None);
        assert_eq!(clean(&"x".repeat(100)).unwrap().len(), 48);
        assert_eq!(clean("a\u{7}b"), Some("ab".to_string()));
    }
}
