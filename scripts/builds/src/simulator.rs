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
//! A host with no iOS runtime, with more than one, or whose runtime lacks the
//! device type cannot take the runs (`Unusable`): builds records the host
//! (host.rs `Refused::AppBuilds(crate::host::AppFault::Simulator)`). `builds host setup` (`set_up`) installs
//! the iOS runtime of the host's Xcode when the host lacks it, deletes every
//! other iOS runtime and its devices, and then removes the record.

use serde::Deserialize;

use crate::fail;
use crate::fail::Result;
use crate::host::sh_quote;

/// The command that lists a host's simulator runtimes.
pub const RUNTIMES: &str = "xcrun simctl list runtimes --json";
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
    /// `18.5`.
    pub version: String,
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
            Unusable::NoDeviceType {
                runtime,
                device_type,
            } => format!("its iOS simulator runtime {runtime} runs no {device_type}"),
        }
    }
}

/// The host's one iOS runtime, from <said>, what `RUNTIMES` printed; or why
/// the host has none it can use.
pub fn the_runtime(said: &str) -> Result<std::result::Result<Runtime, Unusable>> {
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

/// Makes the host's device `builds` of <device_type> on its one iOS runtime
/// and boots it, with <run>, which runs a script on the host and returns what
/// it printed. Returns the device's id, or why the host cannot run it.
pub fn ready(
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    device_type: &str,
) -> Result<std::result::Result<String, Unusable>> {
    let runtime = match the_runtime(&run(RUNTIMES, "reading the host's simulator runtimes")?)? {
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
    run(
        &format!("xcrun simctl bootstatus {} -b", sh_quote(&udid)),
        "booting the simulator device builds",
    )?;
    Ok(Ok(udid))
}

/// The command that lists a host's simulator runtime disk images.
const IMAGES: &str = "xcrun simctl runtime list -j";
/// The command that prints the iOS version of the simulator SDK of the host's
/// Xcode: the version of the runtime that Xcode builds for.
const SDK_VERSION: &str = "xcrun --sdk iphonesimulator --show-sdk-version";
/// The command that installs the iOS runtime of the host's Xcode, through
/// sudo, which asks the person for the password.
const DOWNLOAD: &str = "sudo xcodebuild -downloadPlatform iOS";
/// The platform of an iOS runtime's disk image in `IMAGES`' list.
const IMAGE_PLATFORM: &str = "com.apple.platform.iphonesimulator";

/// A simulator runtime's disk image that `IMAGES` lists.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Image {
    /// The image's id, which `simctl runtime delete` takes.
    pub identifier: String,
    pub version: String,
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

/// What `builds host setup` does to leave a host with one iOS runtime, the
/// one its Xcode builds for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setup {
    /// Whether to install the runtime of the host's Xcode.
    pub download: bool,
    /// The devices on the other iOS runtimes, by id.
    pub delete_devices: Vec<String>,
    /// The images of the other iOS runtimes, by id.
    pub delete_images: Vec<String>,
}

/// What `builds host setup` does on a host with <images> and <devices>,
/// whose Xcode builds for iOS <sdk_version>: install that runtime when no
/// image is of it, and delete every other iOS image and the devices on it.
pub fn setup_plan(images: &[Image], devices: &[Device], sdk_version: &str) -> Setup {
    let ios: Vec<&Image> = images
        .iter()
        .filter(|image| image.platform == IMAGE_PLATFORM)
        .collect();
    let kept = ios.iter().find(|image| image.version == sdk_version);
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
            .filter(|device| others.iter().any(|image| image.runtime == device.runtime))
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
/// one at the terminal, <at_terminal>): leaves the host with the one iOS
/// runtime its Xcode builds for (`setup_plan`), checks that it has, and then
/// removes the host's record of having no runtime it can use. Returns what it
/// says about the host.
pub fn set_up(
    places: &crate::places::Places,
    name: &str,
    at_terminal: bool,
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    sudo: &mut dyn FnMut(&str) -> Result<()>,
) -> Result<String> {
    let sdk = run(SDK_VERSION, "reading the iOS version of the host's Xcode")?;
    let sdk = sdk.trim();
    let plan = setup_plan(
        &images(&run(IMAGES, "reading the host's simulator runtime images")?)?,
        &devices(&run(DEVICES, "reading the host's simulator devices")?)?,
        sdk,
    );
    let mut did = Vec::new();
    if plan.download {
        crate::host::sudo_step(
            name,
            at_terminal,
            &format!(
                "{} lacks the iOS {sdk} simulator runtime of its Xcode",
                crate::host::place(name)
            ),
            &[DOWNLOAD.to_string()],
            sudo,
        )?;
        did.push(format!("installed the iOS {sdk} simulator runtime"));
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
    match the_runtime(&run(RUNTIMES, "reading the host's simulator runtimes")?)? {
        Ok(runtime) if runtime.version == sdk => {}
        Ok(runtime) => fail!(
            "{} has the iOS simulator runtime {} after setup, not the iOS {sdk} runtime of its Xcode",
            crate::host::place(name),
            runtime.name
        ),
        Err(unusable) => fail!(
            "after setup, {} still cannot run iOS simulator runs: {}",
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
        format!("has one iOS simulator runtime, iOS {sdk}, the one its Xcode builds for")
    } else {
        did.join("; ")
    })
}

#[cfg(test)]
#[path = "simulator_tests.rs"]
pub(crate) mod tests;
