//! What a host runs: its processor, as `uname -m` names it there, on macOS,
//! the one OS builds runs on. Every probe asks (host.rs), and a host whose
//! `uname -s` is not Darwin fails the probe.

use crate::fail;
use crate::fail::Result;

/// A host's processor. A program built for one platform runs on every host
/// of that platform and on no other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Platform {
    /// The processor as `uname -m` names it: arm64 on an Apple silicon Mac.
    pub arch: String,
}

impl Platform {
    /// The platform this program runs on, named as `uname -m` names it here.
    #[cfg(test)]
    pub fn here() -> Platform {
        let arch = match std::env::consts::ARCH {
            "aarch64" => "arm64",
            arch => arch,
        };
        Platform {
            arch: arch.to_string(),
        }
    }

    /// Reads the lines `SCRIPT` printed in <text>, and fails for a host that
    /// does not run macOS.
    pub fn parse(text: &str) -> Result<Platform> {
        let value = |key: &str| match crate::host::answer_value(text, key) {
            Some(value) if !value.is_empty() => Ok(value),
            _ => fail!("the host's answer has no {key}: {text:?}"),
        };
        match value("os")? {
            "Darwin" => Ok(Platform {
                arch: value("arch")?.to_string(),
            }),
            other => fail!("the host runs {other:?}, and builds runs only on macOS"),
        }
    }
}

/// Prints the lines `Platform::parse` reads. The scripts after it run sysctl
/// by name, which is in /usr/sbin, so it adds that folder behind the PATH of
/// the caller, which may lack it, as a Bazel action's does.
pub const SCRIPT: &str =
    "PATH=\"$PATH:/usr/sbin\"\nos=$(uname -s)\necho \"os=$os\"\necho \"arch=$(uname -m)\"";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hosts_answer_names_its_processor_and_a_host_that_is_no_mac_fails() {
        assert_eq!(
            Platform::parse("os=Darwin\narch=arm64\n").unwrap(),
            Platform {
                arch: "arm64".to_string()
            }
        );
        assert!(Platform::parse("os=Linux\narch=x86_64\n").is_err());
        assert!(Platform::parse("os=Darwin\n").is_err());
    }

    #[test]
    fn this_mac_names_its_platform_as_uname_does() {
        let output = std::process::Command::new("sh")
            .args(["-c", SCRIPT])
            .output()
            .unwrap();
        assert_eq!(
            Platform::parse(&String::from_utf8_lossy(&output.stdout)).unwrap(),
            Platform::here()
        );
    }
}
