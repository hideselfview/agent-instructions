//! The iOS simulator of a host, which the test and shots runs of a lane whose
//! platform uses the simulator (app_platform.rs) run in. builds help (DISK,
//! iOS simulators) keeps at most one iOS runtime and one device on a Mac, so a
//! host that can take such runs has exactly one iOS runtime, and builds keeps
//! one device on it, named `builds`, of the device type the repo's
//! `.app-build` names (`simulator <app> <device type id>`, app_config.rs).
//!
//! Under the host's simulator lock (simulator_lock.rs), before a run, builds
//! reads the host's runtimes and devices, and `plan` decides what to do with
//! no side effects: use the device `builds` when it is of the wanted type on
//! the one runtime, create it when there is none, or delete it and create it
//! again when its type or runtime differs. builds then boots the device and
//! gives the run its id as `BUILDS_SIMULATOR`. A device with another name is
//! the person's, and builds never touches it.
//!
//! The runtime is the build of iOS that the host's Xcode chose for its iOS
//! SDK (`xcrun simctl runtime match list`, `XcodeChoice`), since several
//! builds of one iOS version exist, such as 24B8117 and 24B91016s of iOS
//! 27.2, and each draws the shots of the host's environment (app_platform.rs).
//!
//! A host with no iOS runtime, with more than one, whose runtime is not the
//! build its Xcode chose, or whose runtime lacks the device type cannot take
//! the runs (`Unusable`): builds records the host (host.rs
//! `Refused::AppBuilds(crate::host::AppFault::Simulator)`). `builds host
//! setup` (`set_up`) reads the runtime build that Apple's index of simulator
//! runtimes names for the iOS SDK of the host's Xcode, installs that build
//! when the host lacks it, sets it as the build its Xcode chooses, deletes
//! every other iOS runtime and its devices, and then removes the record.

use serde::Deserialize;

use crate::fail;
use crate::fail::Result;
use crate::host::sh_quote;

/// The command that lists a host's simulator runtimes.
pub const RUNTIMES: &str = "xcrun simctl list runtimes --json";
/// The command that lists, for each SDK of the host's Xcode, the runtime
/// build that Xcode chose for it.
pub const MATCHES: &str = "xcrun simctl runtime match list -j";
/// The command that lists a host's simulator devices, by runtime.
pub const DEVICES: &str = "xcrun simctl list devices --json";
/// The name of the one device builds keeps on a host.
pub const DEVICE: &str = "builds";
/// The variable that gives a run the id of the booted device.
pub const VARIABLE: &str = "BUILDS_SIMULATOR";
/// The platform word of an iOS runtime in `simctl`'s list.
const IOS: &str = "iOS";
/// The start of every device type's id.
pub const DEVICE_TYPE_PREFIX: &str = "com.apple.CoreSimulator.SimDeviceType.";

#[derive(Deserialize)]
struct RuntimeList {
    runtimes: Vec<Runtime>,
}

/// A simulator runtime that `simctl list runtimes` lists.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Runtime {
    /// `com.apple.CoreSimulator.SimRuntime.iOS-18-5`.
    pub identifier: String,
    /// `iOS 18.5`.
    pub name: String,
    /// The runtime's build: `22F77`.
    pub buildversion: String,
    pub platform: String,
    #[serde(rename = "supportedDeviceTypes")]
    device_types: Vec<DeviceType>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct DeviceType {
    identifier: String,
}

impl Runtime {
    /// Whether the runtime runs devices of the type <device_type>.
    pub fn runs(&self, device_type: &str) -> bool {
        self.device_types
            .iter()
            .any(|known| known.identifier == device_type)
    }
}

/// Why a host cannot run a lane's simulator runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unusable {
    /// The host has no iOS runtime.
    NoRuntime,
    /// The host has more than one iOS runtime: their names.
    SeveralRuntimes(Vec<String>),
    /// The host's one iOS runtime is another build than the one its Xcode
    /// chose: the runtime's name and build, and the chosen build.
    OtherBuild {
        runtime: String,
        build: String,
        chosen: String,
    },
    /// The host's one iOS runtime runs no device of the type the repo names.
    NoDeviceType {
        runtime: String,
        device_type: String,
    },
}

impl Unusable {
    /// The words that say why, after the host's name: "it has no iOS
    /// runtime".
    pub fn words(&self) -> String {
        match self {
            Unusable::NoRuntime => "it has no iOS simulator runtime".to_string(),
            Unusable::SeveralRuntimes(names) => format!(
                "it has {} iOS simulator runtimes ({}), and builds uses a host with one",
                names.len(),
                names.join(", ")
            ),
            Unusable::OtherBuild {
                runtime,
                build,
                chosen,
            } => format!(
                "its iOS simulator runtime is {runtime} ({build}), not the build {chosen} its Xcode chose"
            ),
            Unusable::NoDeviceType {
                runtime,
                device_type,
            } => format!("its iOS simulator runtime {runtime} runs no {device_type}"),
        }
    }
}

/// The iOS SDK of a host's Xcode, and the runtime build Xcode chose for it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct XcodeChoice {
    /// The SDK's name, which `simctl runtime match set` takes:
    /// `iphoneos27.2`.
    sdk: String,
    /// The SDK's build: `24B8118`.
    sdk_build: String,
    /// The runtime build Xcode chose for the SDK: `24B8117`.
    chosen: String,
}

#[derive(Deserialize)]
struct Match {
    platform: String,
    #[serde(rename = "sdkBuild")]
    sdk_build: String,
    #[serde(rename = "chosenRuntimeBuild")]
    chosen: String,
}

/// The platform of the iOS SDK in `MATCHES`' list.
const SDK_PLATFORM: &str = "com.apple.platform.iphoneos";

/// The iOS SDK of the host's Xcode and the runtime build it chose, from
/// <said>, what `MATCHES` printed.
fn xcode_choice(said: &str) -> Result<XcodeChoice> {
    let matches: std::collections::BTreeMap<String, Match> = match serde_json::from_str(said) {
        Ok(matches) => matches,
        Err(error) => fail!("`{MATCHES}` printed what builds cannot read ({error}): {said:?}"),
    };
    let mut ios = matches
        .into_iter()
        .filter(|(_, one)| one.platform == SDK_PLATFORM);
    match (ios.next(), ios.next()) {
        (Some((sdk, one)), None) => Ok(XcodeChoice {
            sdk,
            sdk_build: one.sdk_build,
            chosen: one.chosen,
        }),
        _ => fail!("`{MATCHES}` printed no one iOS SDK: {said:?}"),
    }
}

/// The host's one iOS runtime, the build its Xcode chose, with <run>, which
/// runs a script on the host and returns what it printed; or why the host
/// has none it can use.
pub fn xcodes_runtime(
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
) -> Result<std::result::Result<Runtime, Unusable>> {
    let runtimes = run(RUNTIMES, "reading the host's simulator runtimes")?;
    let matches = run(MATCHES, "reading the runtime builds the host's Xcode chose")?;
    of_xcode(&runtimes, &matches)
}

/// The host's one iOS runtime from <runtimes>, what `RUNTIMES` printed, when
/// it is the build that <matches>, what `MATCHES` printed, names as its
/// Xcode's choice; or why the host has none it can use.
fn of_xcode(runtimes: &str, matches: &str) -> Result<std::result::Result<Runtime, Unusable>> {
    let chosen = xcode_choice(matches)?.chosen;
    Ok(match the_runtime(runtimes)? {
        Ok(runtime) if runtime.buildversion != chosen => Err(Unusable::OtherBuild {
            runtime: runtime.name,
            build: runtime.buildversion,
            chosen,
        }),
        other => other,
    })
}

/// The host's one iOS runtime, from <said>, what `RUNTIMES` printed; or why
/// the host has none it can use.
fn the_runtime(said: &str) -> Result<std::result::Result<Runtime, Unusable>> {
    let list: RuntimeList = match serde_json::from_str(said) {
        Ok(list) => list,
        Err(error) => fail!("`{RUNTIMES}` printed what builds cannot read ({error}): {said:?}"),
    };
    let mut ios: Vec<Runtime> = list
        .runtimes
        .into_iter()
        .filter(|runtime| runtime.platform == IOS)
        .collect();
    Ok(match ios.len() {
        0 => Err(Unusable::NoRuntime),
        1 => Ok(ios.remove(0)),
        _ => Err(Unusable::SeveralRuntimes(
            ios.into_iter().map(|runtime| runtime.name).collect(),
        )),
    })
}

#[derive(Deserialize)]
struct DeviceList {
    devices: std::collections::BTreeMap<String, Vec<ListedDevice>>,
}

#[derive(Deserialize)]
struct ListedDevice {
    udid: String,
    name: String,
    #[serde(rename = "deviceTypeIdentifier")]
    device_type: String,
}

/// A simulator device on a host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub udid: String,
    pub name: String,
    /// Its device type's id.
    pub device_type: String,
    /// The id of the runtime it runs on.
    pub runtime: String,
}

/// The devices in <said>, what `DEVICES` printed.
pub fn devices(said: &str) -> Result<Vec<Device>> {
    let list: DeviceList = match serde_json::from_str(said) {
        Ok(list) => list,
        Err(error) => fail!("`{DEVICES}` printed what builds cannot read ({error}): {said:?}"),
    };
    Ok(list
        .devices
        .into_iter()
        .flat_map(|(runtime, listed)| {
            listed.into_iter().map(move |device| Device {
                udid: device.udid,
                name: device.name,
                device_type: device.device_type,
                runtime: runtime.clone(),
            })
        })
        .collect())
}

/// What builds does with the host's devices before a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// The devices named `builds` to delete, by id.
    pub delete: Vec<String>,
    pub device: UseOrCreate,
}

/// The device a run uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UseOrCreate {
    /// The device named `builds` with this id.
    Use(String),
    /// A new device named `builds`.
    Create,
}

/// What builds does with <devices> so that the run has a device named
/// `builds` of <device_type> on the runtime <runtime>: it uses the first such
/// device, deletes every other device named `builds`, and creates one when
/// none is of the type and runtime. It leaves every device with another
/// name.
pub fn plan(devices: &[Device], runtime: &str, device_type: &str) -> Plan {
    let mut delete = Vec::new();
    let mut device = UseOrCreate::Create;
    for one in devices.iter().filter(|device| device.name == DEVICE) {
        let fits = one.runtime == runtime && one.device_type == device_type;
        if fits && device == UseOrCreate::Create {
            device = UseOrCreate::Use(one.udid.clone());
        } else {
            delete.push(one.udid.clone());
        }
    }
    Plan { delete, device }
}

/// Makes the host's device `builds` of <device_type> on its one iOS runtime,
/// the build its Xcode chose, and boots it, with <run>, which runs a script on the host and returns what
/// it printed. Returns the device's id, or why the host cannot run it.
pub fn ready(
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    device_type: &str,
) -> Result<std::result::Result<String, Unusable>> {
    let runtime = match xcodes_runtime(run)? {
        Ok(runtime) => runtime,
        Err(unusable) => return Ok(Err(unusable)),
    };
    if !runtime.runs(device_type) {
        return Ok(Err(Unusable::NoDeviceType {
            runtime: runtime.name,
            device_type: device_type.to_string(),
        }));
    }
    let devices = devices(&run(DEVICES, "reading the host's simulator devices")?)?;
    let plan = plan(&devices, &runtime.identifier, device_type);
    for udid in &plan.delete {
        run(
            &format!("xcrun simctl delete {}", sh_quote(udid)),
            "deleting the simulator device builds replaces",
        )?;
    }
    let udid = match plan.device {
        UseOrCreate::Use(udid) => udid,
        UseOrCreate::Create => {
            let said = run(
                &format!(
                    "xcrun simctl create {DEVICE} {} {}",
                    sh_quote(device_type),
                    sh_quote(&runtime.identifier)
                ),
                "creating the simulator device builds",
            )?;
            let udid = said.trim();
            if udid.is_empty() || udid.contains(char::is_whitespace) {
                fail!("`xcrun simctl create` printed {said:?}, which is no device id");
            }
            udid.to_string()
        }
    };
    boot(run, &udid)?;
    Ok(Ok(udid))
}

/// Boots the host's device `builds` as an app build left it, of whatever
/// type, on the host's one iOS runtime, the build its Xcode chose, with
/// <run> as for `ready`: for a run whose repo names no device type. Returns
/// the device's id, or why the host cannot run it, and fails when the host
/// has no such device, naming the app build that makes it.
pub fn ready_as_it_is(
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
) -> Result<std::result::Result<String, Unusable>> {
    let runtime = match xcodes_runtime(run)? {
        Ok(runtime) => runtime,
        Err(unusable) => return Ok(Err(unusable)),
    };
    let devices = devices(&run(DEVICES, "reading the host's simulator devices")?)?;
    let Some(device) = devices
        .iter()
        .find(|device| device.name == DEVICE && device.runtime == runtime.identifier)
    else {
        fail!(
            "the host has no simulator device {DEVICE} on {}: an app build that runs tests or shots in the simulator makes it, such as `builds app-build <repo> <ref> --test <Class>` of an ios change",
            runtime.name
        );
    };
    boot(run, &device.udid)?;
    Ok(Ok(device.udid.clone()))
}

/// Boots the device <udid>, and returns once it has booted, with <run> as
/// for `ready`.
fn boot(run: &mut dyn FnMut(&str, &str) -> Result<String>, udid: &str) -> Result<()> {
    run(
        &format!("xcrun simctl bootstatus {} -b", sh_quote(udid)),
        "booting the simulator device builds",
    )?;
    Ok(())
}

/// The command that lists a host's simulator runtime disk images.
const IMAGES: &str = "xcrun simctl runtime list -j";
/// The command that prints, as JSON, Apple's index of the simulator runtimes
/// Xcode downloads, which names the runtime build for each SDK build: the
/// index Xcode itself reads.
const INDEX: &str = "curl -fsSL https://devimages-cdn.apple.com/downloads/xcode/simulators/index2.dvtdownloadableindex | plutil -convert json -o - -";
/// The platform of an iOS runtime's disk image in `IMAGES`' list.
const IMAGE_PLATFORM: &str = "com.apple.platform.iphonesimulator";

/// The command that installs the iOS runtime <build> on a host, through
/// sudo, which asks the person for the password.
fn download(build: &str) -> String {
    format!(
        "sudo xcodebuild -downloadPlatform iOS -buildVersion {}",
        sh_quote(build)
    )
}

/// A simulator runtime's disk image that `IMAGES` lists.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Image {
    /// The image's id, which `simctl runtime delete` takes.
    pub identifier: String,
    /// The runtime's build: `24B8117`.
    pub build: String,
    #[serde(rename = "runtimeIdentifier")]
    pub runtime: String,
    #[serde(rename = "platformIdentifier")]
    pub platform: String,
}

/// The images in <said>, what `IMAGES` printed.
fn images(said: &str) -> Result<Vec<Image>> {
    match serde_json::from_str::<std::collections::BTreeMap<String, Image>>(said) {
        Ok(images) => Ok(images.into_values().collect()),
        Err(error) => fail!("`{IMAGES}` printed what builds cannot read ({error}): {said:?}"),
    }
}

#[derive(Deserialize)]
struct Index {
    #[serde(rename = "sdkToSimulatorMappings")]
    mappings: Vec<Mapping>,
}

#[derive(Deserialize)]
struct Mapping {
    #[serde(rename = "sdkIdentifier")]
    sdk: String,
    #[serde(rename = "sdkBuildUpdate")]
    sdk_build: String,
    #[serde(rename = "simulatorBuildUpdate")]
    runtime_build: String,
    affinity: Option<String>,
}

/// The runtime build that <said>, what `INDEX` printed, names for the iOS
/// SDK <sdk_build>: the build it marks preferred for the SDK, or the one
/// build it names. Fails naming the builds when it names none or several
/// with none preferred.
fn indexed_build(said: &str, sdk_build: &str) -> Result<String> {
    let index: Index = match serde_json::from_str(said) {
        Ok(index) => index,
        Err(error) => fail!("`{INDEX}` printed what builds cannot read ({error})"),
    };
    let named: Vec<Mapping> = index
        .mappings
        .into_iter()
        .filter(|mapping| mapping.sdk.starts_with("iphoneos") && mapping.sdk_build == sdk_build)
        .collect();
    let named: Vec<&Mapping> = named.iter().collect();
    let preferred: Vec<&Mapping> = named
        .iter()
        .copied()
        .filter(|mapping| mapping.affinity.as_deref() == Some("preferred"))
        .collect();
    match (&preferred[..], &named[..]) {
        ([one], _) | ([], [one]) => Ok(one.runtime_build.clone()),
        ([], []) => fail!(
            "Apple's index of simulator runtimes names no runtime for the iOS SDK {sdk_build}"
        ),
        _ => fail!(
            "Apple's index of simulator runtimes names {} for the iOS SDK {sdk_build}, and prefers no one of them",
            named
                .iter()
                .map(|mapping| mapping.runtime_build.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// What `builds host setup` does to leave a host with one iOS runtime, the
/// build its Xcode builds for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setup {
    /// Whether to install the runtime build.
    pub download: bool,
    /// The devices on the other iOS runtimes, by id.
    pub delete_devices: Vec<String>,
    /// The images of the other iOS runtimes, by id.
    pub delete_images: Vec<String>,
}

/// What `builds host setup` does on a host with <images> and <devices> to
/// leave it with the iOS runtime <build>: install that build when no image
/// is of it, and delete every other iOS image and the devices on one. A
/// device on a runtime id that the kept image also has stays, since another
/// build of the same iOS version has the same runtime id.
pub fn setup_plan(images: &[Image], devices: &[Device], build: &str) -> Setup {
    let ios: Vec<&Image> = images
        .iter()
        .filter(|image| image.platform == IMAGE_PLATFORM)
        .collect();
    let kept = ios.iter().find(|image| image.build == build);
    let others: Vec<&&Image> = ios
        .iter()
        .filter(|image| {
            Some(image.identifier.as_str()) != kept.map(|kept| kept.identifier.as_str())
        })
        .collect();
    Setup {
        download: kept.is_none(),
        delete_devices: devices
            .iter()
            .filter(|device| {
                others.iter().any(|image| image.runtime == device.runtime)
                    && kept.is_none_or(|kept| kept.runtime != device.runtime)
            })
            .map(|device| device.udid.clone())
            .collect(),
        delete_images: others
            .iter()
            .map(|image| image.identifier.clone())
            .collect(),
    }
}

/// `builds host setup`'s step for the simulator on host <name>, with <run>
/// running a script there and returning what it printed, and <sudo> running
/// a script there at this terminal (`host::sudo_step`, which fails with no
/// one at the terminal, <at_terminal>): reads the runtime build that Apple's
/// index names for the iOS SDK of the host's Xcode (`indexed_build`), leaves
/// the host with that one iOS runtime (`setup_plan`), sets it as the build
/// its Xcode chooses for the SDK, checks that the host has it, and then
/// removes the host's record of having no runtime it can use. Returns what
/// it says about the host.
pub fn set_up(
    places: &crate::places::Places,
    name: &str,
    at_terminal: bool,
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    sudo: &mut dyn FnMut(&str) -> Result<()>,
) -> Result<String> {
    let choice = xcode_choice(&run(MATCHES, "reading the iOS SDK of the host's Xcode")?)?;
    let build = indexed_build(
        &run(INDEX, "reading Apple's index of simulator runtimes")?,
        &choice.sdk_build,
    )?;
    let plan = setup_plan(
        &images(&run(IMAGES, "reading the host's simulator runtime images")?)?,
        &devices(&run(DEVICES, "reading the host's simulator devices")?)?,
        &build,
    );
    let mut did = Vec::new();
    if plan.download {
        crate::host::sudo_step(
            name,
            at_terminal,
            &format!(
                "{} lacks the iOS simulator runtime {build} of its Xcode",
                crate::host::place(name)
            ),
            &[download(&build)],
            sudo,
        )?;
        did.push(format!("installed the iOS simulator runtime {build}"));
    }
    for udid in &plan.delete_devices {
        run(
            &format!("xcrun simctl delete {}", sh_quote(udid)),
            "deleting a simulator device of another iOS runtime",
        )?;
    }
    for image in &plan.delete_images {
        run(
            &format!("xcrun simctl runtime delete {}", sh_quote(image)),
            "deleting another iOS simulator runtime",
        )?;
    }
    if !plan.delete_images.is_empty() {
        did.push(format!(
            "deleted {} and {}",
            crate::text::counted(
                plan.delete_images.len(),
                "other iOS runtime",
                "other iOS runtimes"
            ),
            crate::text::counted(
                plan.delete_devices.len(),
                "device on them",
                "devices on them"
            )
        ));
    }
    if choice.chosen != build {
        run(
            &format!(
                "xcrun simctl runtime match set {} {}",
                sh_quote(&choice.sdk),
                sh_quote(&build)
            ),
            "setting the runtime build the host's Xcode chooses",
        )?;
        did.push(format!(
            "set {build} as the runtime its Xcode chooses for {}",
            choice.sdk
        ));
    }
    // The host's Xcode chooses the build: setup read that choice or set it.
    match the_runtime(&run(RUNTIMES, "reading the host's simulator runtimes")?)? {
        Ok(runtime) if runtime.buildversion == build => {}
        Ok(runtime) => fail!(
            "{} has the iOS simulator runtime {} ({}) after setup, not the build {build} of its Xcode",
            crate::host::place(name),
            runtime.name,
            runtime.buildversion
        ),
        Err(unusable) => fail!(
            "after setup, {} still cannot run iOS simulator runs on the runtime {build} of its Xcode: {}",
            crate::host::place(name),
            unusable.words()
        ),
    }
    crate::host::clear_refusal(
        places,
        crate::host::Refused::AppBuilds(crate::host::AppFault::Simulator),
        name,
    )?;
    Ok(if did.is_empty() {
        format!("has one iOS simulator runtime, {build}, the build its Xcode chose")
    } else {
        did.join("; ")
    })
}

#[cfg(test)]
#[path = "simulator_tests.rs"]
pub(crate) mod tests;
