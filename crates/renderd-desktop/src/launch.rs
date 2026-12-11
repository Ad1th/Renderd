//! Deciding what to run when the user presses start.

use crate::address::{is_connection_code, normalize_host, INVITE_ENV};
use crate::command::{host_args, viewer_args};
use crate::pin::{parse_pin, PIN_ENV};
use crate::role::Role;
use crate::settings::Settings;

/// What to start, worked out from the settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    /// Which binary to run.
    pub role: Role,
    /// Its arguments.
    pub args: Vec<String>,
    /// Viewer only: the address to dial, already normalised. `None` lets the
    /// viewer find a host on the network itself.
    pub host: Option<String>,
    /// Extra environment for the child, such as the pairing PIN.
    ///
    /// Kept apart from `args` so secrets never show on a command line.
    pub env: Vec<(String, String)>,
}

/// Plans a launch for the role in `settings`.
///
/// `typed_host` is what the user typed into the address field, if anything.
/// It only matters when viewing; blank text means "find the host for me".
/// `typed_pin` is the pairing PIN field, also only used when viewing. It goes
/// to the viewer in [`PIN_ENV`].
///
/// # Errors
/// Returns a sentence for the window when the typed address or PIN is not
/// usable.
pub fn plan(
    settings: &Settings,
    typed_host: Option<&str>,
    typed_pin: Option<&str>,
) -> Result<Launch, String> {
    match settings.role {
        Role::Host => Ok(Launch {
            role: Role::Host,
            args: host_args(&settings.host),
            host: None,
            env: Vec::new(),
        }),
        Role::Viewer => {
            let typed = typed_host.map(str::trim).filter(|text| !text.is_empty());
            // A connection code goes to the viewer whole; it is not a host
            // to remember.
            let code = typed.filter(|text| is_connection_code(text));
            let host = typed
                .filter(|_| code.is_none())
                .map(normalize_host)
                .transpose()?;
            let pin = typed_pin.map(parse_pin).transpose()?.flatten();
            let env = pin
                .map(|pin| (PIN_ENV.to_string(), pin))
                .into_iter()
                .chain(code.map(|code| (INVITE_ENV.to_string(), code.to_string())))
                .collect();
            Ok(Launch {
                role: Role::Viewer,
                args: viewer_args(&settings.viewer, host.as_deref()),
                host,
                env,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(role: Role) -> Settings {
        Settings {
            role,
            ..Settings::default()
        }
    }

    #[test]
    fn sharing_ignores_a_typed_address() {
        let launch = plan(&settings(Role::Host), Some("10.0.0.1"), None).unwrap();
        assert_eq!(launch.role, Role::Host);
        assert_eq!(launch.host, None);
        assert!(!launch.args.contains(&"--host".to_string()));
    }

    #[test]
    fn viewing_dials_a_typed_address() {
        let launch = plan(&settings(Role::Viewer), Some(" 10.0.0.1 "), None).unwrap();
        assert_eq!(launch.host.as_deref(), Some("10.0.0.1:4433"));
        assert!(launch
            .args
            .windows(2)
            .any(|w| w == ["--host", "10.0.0.1:4433"]));
    }

    #[test]
    fn a_blank_address_means_discovery() {
        for typed in [None, Some(""), Some("   ")] {
            let launch = plan(&settings(Role::Viewer), typed, None).unwrap();
            assert_eq!(launch.host, None);
            assert!(!launch.args.contains(&"--host".to_string()));
        }
    }

    #[test]
    fn a_connection_code_goes_to_the_viewer_and_is_not_remembered() {
        let code = "RD-04002-16000-1044E-BDMT0";
        let launch = plan(&settings(Role::Viewer), Some(code), None).unwrap();
        assert_eq!(launch.host, None);
        assert!(!launch.args.contains(&"--host".to_string()));
        assert_eq!(
            launch.env,
            [("RENDERD_INVITE".to_string(), code.to_string())]
        );
    }

    #[test]
    fn a_bad_address_stops_the_launch() {
        let error = plan(&settings(Role::Viewer), Some("my-mac"), None).unwrap_err();
        assert!(error.contains("my-mac"));
    }

    #[test]
    fn a_typed_pin_goes_to_the_viewer_in_the_environment() {
        let launch = plan(&settings(Role::Viewer), None, Some("123 456")).unwrap();
        assert_eq!(
            launch.env,
            [("RENDERD_PIN".to_string(), "123456".to_string())]
        );
        assert!(!launch.args.iter().any(|arg| arg.contains("123456")));
        assert!(!launch.args.contains(&"--pin".to_string()));
    }

    #[test]
    fn no_pin_means_no_environment() {
        for typed in [None, Some(""), Some("  ")] {
            let launch = plan(&settings(Role::Viewer), None, typed).unwrap();
            assert_eq!(launch.env, Vec::<(String, String)>::new());
        }
    }

    #[test]
    fn a_bad_pin_stops_the_launch() {
        let error = plan(&settings(Role::Viewer), None, Some("12345")).unwrap_err();
        assert!(error.contains("6 digits"));
    }

    #[test]
    fn sharing_never_takes_a_pin() {
        let launch = plan(&settings(Role::Host), None, Some("123456")).unwrap();
        assert_eq!(launch.env, Vec::<(String, String)>::new());
    }
}
