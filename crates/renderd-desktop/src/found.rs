//! Hosts on the local network, as `renderd-viewer --list-hosts` reports them.

use serde::{Deserialize, Serialize};

/// How long the viewer looks for hosts each time, in seconds.
pub const LIST_SECONDS: u64 = 2;

/// Arguments that make the viewer list hosts and exit.
#[must_use]
pub fn list_args() -> Vec<String> {
    vec!["--list-hosts".to_string(), LIST_SECONDS.to_string()]
}

/// A computer sharing its screen on this network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundHost {
    /// Stable id of the host.
    pub id: String,
    /// The computer's name.
    pub name: String,
    /// `ip:port` to connect to.
    pub address: String,
}

/// Reads the viewer's output. Anything that is not the expected JSON gives
/// an empty list: a missing list only means the user types an address.
#[must_use]
pub fn parse(stdout: &str) -> Vec<FoundHost> {
    let Some(line) = stdout
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with('['))
    else {
        return Vec::new();
    };
    let mut hosts: Vec<FoundHost> = serde_json::from_str(line).unwrap_or_default();
    hosts.retain(|host| crate::address::normalize_host(&host.address).is_ok());
    hosts.truncate(8);
    hosts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_last_json_line() {
        let out = "noise\n[{\"id\":\"a\",\"name\":\"Studio\",\"address\":\"192.168.1.5:4433\"}]\n";
        let hosts = parse(out);
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].name, "Studio");
    }

    #[test]
    fn bad_output_is_an_empty_list() {
        assert_eq!(parse(""), Vec::new());
        assert_eq!(parse("[not json"), Vec::new());
    }

    #[test]
    fn unusable_addresses_are_dropped() {
        let out = "[{\"id\":\"a\",\"name\":\"x\",\"address\":\"\"}]";
        assert_eq!(parse(out), Vec::new());
    }
}
