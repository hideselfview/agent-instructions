//! What each platform of a lane needs from the host that builds it: the
//! environment its shots are drawn in, whether it builds with Xcode, whether
//! its shots open windows on the host's display, whether its test and shots
//! runs use the host's iOS simulator, and what the removed `builds build-app`
//! did with the built app, which the `.app-build` check still reads. Other code asks the lane's row, and matches on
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

use crate::lane::Lane;
use boards::app_build::Platform;

/// What the removed `builds build-app` did with the app a platform builds,
/// which says which lines `.app-build` needs for it (app_config.rs).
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

/// The facts of one platform's row.
pub trait Host {
    /// Whether the platform's test and shots runs run in the host's iOS
    /// simulator: each holds the simulator lock (simulator_lock.rs) and gets
    /// the device builds keeps there (simulator.rs).
    fn uses_simulator(&self) -> bool;

    /// What the removed `builds build-app` did with the built app.
    fn install(&self) -> Install;
}

struct Mac;
struct Ios;
struct Android;
struct Web;

impl Host for Mac {
    fn uses_simulator(&self) -> bool {
        false
    }

    fn install(&self) -> Install {
        Install::CopiedApp
    }
}

impl Host for Ios {
    fn uses_simulator(&self) -> bool {
        true
    }

    fn install(&self) -> Install {
        Install::None
    }
}

impl Host for Android {
    fn uses_simulator(&self) -> bool {
        false
    }

    fn install(&self) -> Install {
        Install::OnDevice
    }
}

impl Host for Web {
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
