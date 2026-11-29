//! What each platform of a lane needs from the host that builds it: the
//! environment its shots are drawn in, whether it builds with Xcode, whether
//! its shots open windows on the host's display, whether its test and shots
//! runs use the host's iOS simulator, and what `builds build-app` does with
//! the built app. Other code asks the lane's row, and matches on
//! the lane for none of these.
//!
//! The environment is the host software that draws the shots. A shot's
//! picture and element list depend on it: the same app draws
//! "largecircle.fill.circle" on one macOS and "Large Filled Circle Inside A
//! Circle" on another, as the accessibility label of one SF Symbol. So builds
//! keys each cached run and each cached shot by the environment it was made in
//! (shots_cache.rs), and a shots run compares only with a run of its own
//! environment.
//!
//! The mac platform's environment is the macOS build and the Xcode build of
//! the host that draws the shots, `<macOS build>-<Xcode build>`
//! (`26B131-17C529`), from `sw_vers -buildVersion` and the `Build version`
//! line of `xcodebuild -version`. The android platform's is the host's
//! OS name and machine architecture from `uname -sm` (`Darwin-arm64`), since
//! Robolectric loads native graphics per OS and architecture. The ios
//! platform's is the Xcode build and the build of the host's one iOS
//! simulator runtime, `<Xcode build>-<iOS runtime build>` (`27B52-22F77`),
//! from `xcodebuild -version` and `xcrun simctl list runtimes --json`; a host
//! with no iOS runtime, several, or one that is not the build its Xcode chose
//! (`xcrun simctl runtime match list -j`) has none (simulator.rs
//! `Unusable`). A lane reads it
//! from the host of the checkout it builds in, when it takes the checkout,
//! and never from a constant: a host's Xcode and macOS change when the person
//! upgrades them.

use crate::fail;
use crate::fail::Result;
use crate::lane::Lane;
use boards::app_build::Platform;

/// The command that prints the macOS build of a Mac.
const SW_VERS: &str = "sw_vers -buildVersion";
/// The command that prints the Xcode version and build of a Mac.
const XCODEBUILD: &str = "xcodebuild -version";
/// The command that prints a host's OS name and machine architecture.
const UNAME: &str = "uname -sm";

/// What `builds build-app` does with the app a platform builds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Install {
    /// Copies the built `.app` into `~/Applications/<repo>-test`, replacing
    /// the running copy.
    CopiedApp,
    /// The build installs the app on the device of the Mac it runs on.
    OnDevice,
    /// The platform has no `build-app`.
    None,
}

/// What a host's answers give of a platform's environment: the environment,
/// or why the host cannot build the platform.
pub type Reading = std::result::Result<String, crate::simulator::Unusable>;

/// The facts of one platform's row.
pub trait Host {
    /// The environment of the platform's shots on a host that answers the
    /// scripts <run> is given with what they print, or why the host cannot
    /// build the platform; fails with what they printed when one fails or
    /// prints no build.
    fn environment(&self, run: &mut dyn FnMut(&str, &str) -> Result<String>) -> Result<Reading>;

    /// Whether the platform builds with Xcode, so a host whose Xcode cannot
    /// start (xcode.rs), or whose UI tests time out turning on automation
    /// mode (ui_test_settings.rs), cannot build it.
    fn builds_with_xcode(&self) -> bool;

    /// Whether the platform's steps open windows on the host: they take the
    /// window lock, wait while the host gives a reason it cannot show their
    /// windows (host_display.rs), and keep the display on
    /// (app_remote.rs).
    fn opens_windows(&self) -> bool;

    /// Whether the platform's test and shots runs run in the host's iOS
    /// simulator: each holds the simulator lock (simulator_lock.rs) and gets
    /// the device builds keeps there (simulator.rs).
    fn uses_simulator(&self) -> bool;

    /// What `builds build-app` does with the built app.
    fn install(&self) -> Install;
}

struct Mac;
struct Ios;
struct Android;
struct Web;

impl Host for Mac {
    fn environment(&self, run: &mut dyn FnMut(&str, &str) -> Result<String>) -> Result<Reading> {
        let macos = run(SW_VERS, "reading the host's macOS build")?;
        let xcode = run(XCODEBUILD, "reading the host's Xcode build")?;
        parse_mac(&macos, &xcode).map(Ok)
    }

    fn builds_with_xcode(&self) -> bool {
        true
    }

    fn opens_windows(&self) -> bool {
        true
    }

    fn uses_simulator(&self) -> bool {
        false
    }

    fn install(&self) -> Install {
        Install::CopiedApp
    }
}

impl Host for Ios {
    fn environment(&self, run: &mut dyn FnMut(&str, &str) -> Result<String>) -> Result<Reading> {
        let xcode = run(XCODEBUILD, "reading the host's Xcode build")?;
        let runtimes = run(
            crate::simulator::RUNTIMES,
            "reading the host's simulator runtimes",
        )?;
        let matches = run(
            crate::simulator::MATCHES,
            "reading the runtime builds the host's Xcode chose",
        )?;
        parse_ios(&xcode, &runtimes, &matches)
    }

    fn builds_with_xcode(&self) -> bool {
        true
    }

    fn opens_windows(&self) -> bool {
        false
    }

    fn uses_simulator(&self) -> bool {
        true
    }

    fn install(&self) -> Install {
        Install::None
    }
}

impl Host for Android {
    fn environment(&self, run: &mut dyn FnMut(&str, &str) -> Result<String>) -> Result<Reading> {
        parse_uname(&run(UNAME, "reading the host's OS and architecture")?).map(Ok)
    }

    fn builds_with_xcode(&self) -> bool {
        false
    }

    fn opens_windows(&self) -> bool {
        false
    }

    fn uses_simulator(&self) -> bool {
        false
    }

    fn install(&self) -> Install {
        Install::OnDevice
    }
}

impl Host for Web {
    fn environment(&self, run: &mut dyn FnMut(&str, &str) -> Result<String>) -> Result<Reading> {
        parse_uname(&run(UNAME, "reading the host's OS and architecture")?).map(Ok)
    }

    fn builds_with_xcode(&self) -> bool {
        false
    }

    fn opens_windows(&self) -> bool {
        false
    }

    fn uses_simulator(&self) -> bool {
        false
    }

    fn install(&self) -> Install {
        Install::None
    }
}

/// The row of <lane>'s platform.
pub fn of(lane: Lane) -> &'static dyn Host {
    match lane.platform() {
        Platform::Mac => &Mac,
        Platform::Ios => &Ios,
        Platform::Android => &Android,
        Platform::Web => &Web,
    }
}

/// The mac environment that <sw_vers> (what `sw_vers -buildVersion` printed)
/// and <xcodebuild> (what `xcodebuild -version` printed) name.
pub fn parse_mac(sw_vers: &str, xcodebuild: &str) -> Result<String> {
    let macos = sw_vers.trim();
    if macos.is_empty() || macos.contains(char::is_whitespace) {
        fail!("`{SW_VERS}` printed {sw_vers:?}, which is no macOS build");
    }
    folder_safe(&format!("{macos}-{}", xcode_build(xcodebuild)?))
}

/// The ios environment that <xcodebuild> (what `xcodebuild -version`
/// printed), <runtimes> (what `xcrun simctl list runtimes --json` printed)
/// and <matches> (what `xcrun simctl runtime match list -j` printed) name,
/// or why the host has no iOS runtime it can use.
pub fn parse_ios(xcodebuild: &str, runtimes: &str, matches: &str) -> Result<Reading> {
    let xcode = xcode_build(xcodebuild)?;
    Ok(match crate::simulator::of_xcode(runtimes, matches)? {
        Ok(runtime) => Ok(folder_safe(&format!("{xcode}-{}", runtime.buildversion))?),
        Err(unusable) => Err(unusable),
    })
}

/// The Xcode build on the `Build version` line of <xcodebuild>, what
/// `xcodebuild -version` printed.
fn xcode_build(xcodebuild: &str) -> Result<&str> {
    match xcodebuild
        .lines()
        .find_map(|line| line.trim().strip_prefix("Build version "))
        .map(str::trim)
        .filter(|build| !build.is_empty() && !build.contains(char::is_whitespace))
    {
        Some(build) => Ok(build),
        None => fail!("`{XCODEBUILD}` printed no `Build version` line: {xcodebuild:?}"),
    }
}

/// The android environment that <uname> (what `uname -sm` printed) names:
/// the OS name and the machine, joined by a dash.
pub fn parse_uname(uname: &str) -> Result<String> {
    let words: Vec<&str> = uname.split_whitespace().collect();
    let [system, machine] = words[..] else {
        fail!("`{UNAME}` printed {uname:?}, which is no OS name and machine");
    };
    folder_safe(&format!("{system}-{machine}"))
}

/// <environment> when it can be one folder's name in the shots cache.
fn folder_safe(environment: &str) -> Result<String> {
    if !environment
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        fail!("{environment:?} cannot be a folder's name in the shots cache");
    }
    Ok(environment.to_string())
}

#[cfg(test)]
#[path = "app_platform_tests.rs"]
mod tests;
