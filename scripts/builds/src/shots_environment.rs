//! The host software that draws a platform's shots. A shot's picture and
//! element list depend on it: the same app draws "largecircle.fill.circle" on
//! one macOS and "Large Filled Circle Inside A Circle" on another, as the
//! accessibility label of one SF Symbol. So builds keys each cached run by the
//! environment it was made in (shots_cache.rs), a shots run compares only
//! with a run of its own environment, and each shots test's action carries it,
//! so Bazel answers no take with the pictures another environment drew.
//!
//! The mac platform's environment is the Mac's macOS build and Xcode build,
//! `<macOS build>-<Xcode build>` (`26B131-17C529`). The android platform's is
//! its OS name and machine architecture from `uname -sm` (`Darwin-arm64`),
//! since Robolectric loads native graphics per OS and architecture. The ios
//! platform's is the Xcode build and the build of the Mac's one iOS simulator
//! runtime, `<Xcode build>-<iOS runtime build>` (`27B52-22F77`).

use boards::app_build::Platform;

use crate::fail;
use crate::fail::Result;
use crate::host::Host;
use crate::remote::Transport;
use crate::tool::Tool;

/// The script that prints the Xcode build.
const XCODE: &str = "xcodebuild -version | sed -n 's/^Build version //p'";

/// The environment that <host> draws <platform>'s shots in. Fails for a host
/// that cannot draw them.
pub fn of(tool: &Tool, host: &Host, platform: Platform) -> Result<String> {
    let ssh = tool.ssh();
    let transport = Transport {
        places: &tool.places,
        ssh: &ssh,
        host,
    };
    let mut run = |script: &str, what: &str| -> Result<String> {
        Ok(transport.capture(script, what)?.trim().to_string())
    };
    match platform {
        Platform::Mac => {
            let macos = run("sw_vers -buildVersion", "reading the macOS build")?;
            let xcode = run(XCODE, "reading the Xcode build")?;
            joined(&macos, &xcode)
        }
        Platform::Android => {
            let system = run("uname -sm", "reading the OS and the architecture")?;
            let (os, machine) = system.split_once(' ').unwrap_or((&system, ""));
            joined(os, machine)
        }
        Platform::Ios => {
            let xcode = run(XCODE, "reading the Xcode build")?;
            match crate::simulator::xcodes_runtime(&mut run)? {
                Ok(runtime) => joined(&xcode, &runtime.buildversion),
                Err(why) => fail!("{} can draw no iOS shots: {}", host.name, why.words()),
            }
        }
        Platform::Web => fail!("builds takes no web shots yet"),
    }
}

/// `<first>-<second>`, which names one folder of the cache.
fn joined(first: &str, second: &str) -> Result<String> {
    let word = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
    };
    if !word(first) || !word(second) {
        fail!("{first:?} and {second:?} name no environment");
    }
    Ok(format!("{first}-{second}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_environment_joins_two_words_and_refuses_anything_else() {
        assert_eq!(joined("26B131", "27B52").unwrap(), "26B131-27B52");
        assert!(joined("", "27B52").is_err());
        assert!(joined("26B131", "a b").is_err());
        assert!(joined("26B131", "a/b").is_err());
    }
}
