//! The iOS simulator devices of a host, which the test and shots runs of a
//! lane whose platform uses the simulator (app_platform.rs) run in. builds
//! help (DISK, iOS simulators) keeps one iOS runtime on a Mac, the read-only
//! image every device boots from, so a host that can take such runs has
//! exactly one iOS runtime. builds keeps devices on it named `builds-1`,
//! `builds-2` and on, each of the device type the repo's `.app-build` names
//! (`simulator <app> <device type id>`, app_config.rs), and each run leases
//! one (simulator_lock.rs), so runs on one host go at once, each in a device
//! of its own, as many as the host's memory books (reservations.rs).
//!
//! Holding its lease, before a run, builds reads the host's runtimes and
//! devices, and `plan` decides what to do with no side effects: use the
//! leased device when it is of the wanted type on the one runtime, create it
//! when there is none, or delete it and create it again when its type or
//! runtime differs. builds then boots the device and gives the run its id as
//! `BUILDS_SIMULATOR`. A device whose name builds does not give is the
//! person's, and builds never touches it.
//!
//! CoreSimulator keeps each device in the default device set, in the home
//! folder, and xcodebuild finds a device by id only there. A device's data
//! (its installed apps, containers and settings, 3 to 4 GB after a shots
//! run) is the device folder's `data`, so builds keeps it in the host's
//! builds root instead, `<root>/simulators/<udid>` (`DATA_FOLDER`), and the
//! device's `data` is a link to it. `create` makes the link as it creates
//! the device, and `delete` deletes the data with the device. A run whose
//! leased device keeps its data in the home folder fails and names it
//! (`Unusable::DataInHome`), and `set_up` moves such a device's data by
//! deleting and creating the device again.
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
use crate::simulator_log::{Change, Log};

/// The command that lists a host's simulator runtimes.
pub const RUNTIMES: &str = "xcrun simctl list runtimes --json";
/// The command that lists, for each SDK of the host's Xcode, the runtime
/// build that Xcode chose for it.
pub const MATCHES: &str = "xcrun simctl runtime match list -j";
/// The command that lists a host's simulator devices, by runtime.
pub const DEVICES: &str = "xcrun simctl list devices --json";
/// The folder of a host's builds root that keeps the data of builds'
/// devices, a folder for each named for the device's id.
pub const DATA_FOLDER: &str = "simulators";

/// A host's builds root, as the script lines that set `BUILDS_ROOT` to it,
/// which each script that reads or writes the devices' data starts with.
pub struct BuildsRoot {
    lines: String,
}

impl BuildsRoot {
    /// This Mac's builds root, <root>.
    pub fn here(root: &std::path::Path) -> BuildsRoot {
        BuildsRoot {
            lines: crate::remote::local_root_lines(root),
        }
    }

    /// The builds root of <host>: this Mac's, <places>' root, or the one the
    /// host's shell finds (remote.rs `builds_root_lines`).
    pub fn of(places: &crate::places::Places, host: &crate::host::Host) -> BuildsRoot {
        BuildsRoot {
            lines: crate::remote::builds_root_lines(places, host),
        }
    }

    /// <script> with `BUILDS_ROOT` set, `udid` to the device id that the
    /// shell word <udid> gives, `home` to the device's data in the default
    /// device set and `data` to the folder in the builds root that keeps it.
    fn script(&self, udid: &str, script: &str) -> String {
        format!(
            "{}udid={udid}\nhome=\"$HOME/Library/Developer/CoreSimulator/Devices/$udid/data\"\ndata=\"$BUILDS_ROOT/{DATA_FOLDER}/$udid\"\n{script}",
            self.lines,
        )
    }
}

/// The start of the name of each device builds keeps on a host: `builds-1`,
/// `builds-2`.
pub const DEVICE: &str = "builds";

/// The name of builds' device <number>, counted from 1: `builds-2`.
pub fn device_name(number: usize) -> String {
    format!("{DEVICE}-{number}")
}

/// The number of the device builds keeps named <name>: 2 for `builds-2`.
pub fn device_number(name: &str) -> Option<usize> {
    let number = name.strip_prefix(DEVICE)?.strip_prefix('-')?;
    number
        .bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| number.parse().ok())
        .flatten()
        .filter(|number| *number > 0)
}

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
    /// The leased device keeps its data in the home folder, not in the
    /// builds root: its name.
    DataInHome { device: String },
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
            Unusable::DataInHome { device } => format!(
                "its simulator device {device} keeps its data in the home folder, not on the build volume, and `builds host setup` moves it"
            ),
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
    /// `Booted` or `Shutdown`.
    state: String,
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
    /// Whether it is booted: a device a step used stays booted as the host's
    /// warm device (simulator_lock.rs `stop_unused`).
    pub booted: bool,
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
                booted: device.state == "Booted",
            })
        })
        .collect())
}

/// What builds does with the host's devices before a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// The devices with the leased device's name to delete, by id.
    pub delete: Vec<String>,
    pub device: UseOrCreate,
}

/// The device a run uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UseOrCreate {
    /// The leased device, with this id.
    Use(String),
    /// A new device with the leased device's name.
    Create,
}

/// What builds does with <devices> so that the run has a device named
/// <name>, the device it leased, of <device_type> on the runtime <runtime>:
/// it uses the first such device, deletes every other device named <name>,
/// and creates one when none is of the type and runtime. It leaves every
/// device with another name.
pub fn plan(devices: &[Device], name: &str, runtime: &str, device_type: &str) -> Plan {
    let mut delete = Vec::new();
    let mut device = UseOrCreate::Create;
    for one in devices.iter().filter(|device| device.name == name) {
        let fits = one.runtime == runtime && one.device_type == device_type;
        if fits && device == UseOrCreate::Create {
            device = UseOrCreate::Use(one.udid.clone());
        } else {
            delete.push(one.udid.clone());
        }
    }
    Plan { delete, device }
}

/// Makes the host's device <name>, the device the run leased, of
/// <device_type> on its one iOS runtime, the build its Xcode chose, and
/// boots it unless it is booted, with <run>, which runs a script on the host and returns what it
/// printed, writing each change of a device to <log>. Returns the device's
/// id, or why the host cannot run it.
pub fn ready(
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    log: &Log,
    root: &BuildsRoot,
    name: &str,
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
    let devices = read_devices(run, log)?;
    let plan = plan(&devices, name, &runtime.identifier, device_type);
    for udid in &plan.delete {
        delete(
            run,
            log,
            root,
            listed(&devices, udid),
            "its device type or runtime is not the one the run needs",
        )?;
    }
    let (udid, booted) = match plan.device {
        UseOrCreate::Use(udid) => {
            if let Some(unusable) = in_home(run, root, name, &udid)? {
                return Ok(Err(unusable));
            }
            let booted = devices.iter().any(|one| one.udid == udid && one.booted);
            (udid, booted)
        }
        UseOrCreate::Create => (
            create(
                run,
                log,
                root,
                (name, device_type, &runtime),
                "the host has no device of that name, type and runtime",
            )?,
            false,
        ),
    };
    // A device a step left booted is the host's warm device: the next step
    // that leases it skips the boot.
    if booted {
        crate::output::note(format!("simulator {name} already booted"));
    } else {
        boot(run, log, name, &udid, BOOT_FOR_LEASE)?;
    }
    Ok(Ok(udid))
}

/// Why the existing device <name>, whose id is <udid>, cannot run, when it
/// keeps its data in the home folder, with <run> as for `ready`. A device
/// that `create` made keeps it in the builds root.
fn in_home(
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    root: &BuildsRoot,
    name: &str,
    udid: &str,
) -> Result<Option<Unusable>> {
    Ok(
        (!is_linked(run, root, name, udid)?).then(|| Unusable::DataInHome {
            device: name.to_string(),
        }),
    )
}

/// Whether the device <name>, whose id is <udid>, keeps its data in the
/// builds root: whether its `data` links there.
fn is_linked(
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    root: &BuildsRoot,
    name: &str,
    udid: &str,
) -> Result<bool> {
    let said = run(
        &root.script(
            &sh_quote(udid),
            r#"if [ "$(readlink "$home")" = "$data" ]; then echo linked; else echo home; fi"#,
        ),
        &format!("reading where the simulator device {name} keeps its data"),
    )?;
    Ok(said.trim() == "linked")
}

/// The device of <devices> whose id is <udid>, which the caller found in
/// them.
fn listed<'a>(devices: &'a [Device], udid: &str) -> &'a Device {
    devices
        .iter()
        .find(|device| device.udid == udid)
        .expect("the id is of a listed device")
}

/// Deletes <device> and its data in the builds root, with <run> as for
/// `ready`, because of <why>, writing each change to <log>. A warm device is
/// booted, and `simctl delete` fails on one, so it shuts down first.
fn delete(
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    log: &Log,
    root: &BuildsRoot,
    device: &Device,
    why: &str,
) -> Result<()> {
    if device.booted {
        shut_down(
            run,
            log,
            (&device.name, &device.udid),
            &format!(
                "builds deletes it, since {why}, and `simctl delete` fails on a booted device"
            ),
        )?;
    }
    log.change(Change::Delete, (&device.name, &device.udid), why, || {
        run(
            &root.script(
                &sh_quote(&device.udid),
                r#"xcrun simctl delete "$udid" && rm -rf "$data""#,
            ),
            &format!("deleting the simulator device {}", device.name),
        )
        .map(|_| ())
    })
}

/// Creates the device <name> of <device_type> on <runtime> with <run> as
/// for `ready`, because of <why>, writing the change to <log>, with its data
/// in the builds root, and returns its id. When
/// the data cannot move there, the script deletes the device again and
/// fails, so a device builds creates always keeps its data there. The script
/// also checks that `simctl create` printed one device id, before it moves
/// anything, and fails naming what it printed.
fn create(
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    log: &Log,
    root: &BuildsRoot,
    (name, device_type, runtime): (&str, &str, &Runtime),
    why: &str,
) -> Result<String> {
    log.create(name, why, || {
        let said = run(
            &root.script(
                &format!(
                    "$(xcrun simctl create {} {} {})",
                    sh_quote(name),
                    sh_quote(device_type),
                    sh_quote(&runtime.identifier)
                ),
                &format!(
                    r#"case "$udid" in
'' | *[[:space:]]*)
  echo "xcrun simctl create printed '$udid', which is no device id" >&2
  exit 1
  ;;
esac
if mkdir -p "$BUILDS_ROOT/{DATA_FOLDER}" && mv "$home" "$data" && ln -s "$data" "$home"; then
  echo "$udid"
else
  xcrun simctl delete "$udid"
  rm -rf "$data"
  exit 1
fi"#
                ),
            ),
            &format!("creating the simulator device {name}"),
        )?;
        Ok(said.trim().to_string())
    })
}

/// Boots the host's device <name>, the device the run leased, as app builds
/// left builds' devices, on the host's one iOS runtime, the build its Xcode
/// chose, with <run> as for `ready`: for a run whose repo names no device
/// type. When <name> does not exist, builds creates it of the type of
/// another of its devices on the runtime. Returns the device's id, or why
/// the host cannot run it, and fails when the host has none of builds'
/// devices, naming the app build that makes them.
pub fn ready_as_it_is(
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    log: &Log,
    root: &BuildsRoot,
    name: &str,
) -> Result<std::result::Result<String, Unusable>> {
    let runtime = match xcodes_runtime(run)? {
        Ok(runtime) => runtime,
        Err(unusable) => return Ok(Err(unusable)),
    };
    let devices = read_devices(run, log)?;
    let ours: Vec<&Device> = devices
        .iter()
        .filter(|device| {
            device_number(&device.name).is_some() && device.runtime == runtime.identifier
        })
        .collect();
    let udid = match ours.iter().find(|device| device.name == name) {
        Some(device) => {
            if let Some(unusable) = in_home(run, root, name, &device.udid)? {
                return Ok(Err(unusable));
            }
            device.udid.clone()
        }
        None => match ours.first() {
            Some(other) => create(
                run,
                log,
                root,
                (name, &other.device_type, &runtime),
                "the host has no device of that name",
            )?,
            None => fail!(
                "the host has no simulator device of builds on {}: an app build that runs tests or shots in the simulator makes them, such as `builds app-build <repo> <ref> --test <Class>` of an ios change",
                runtime.name
            ),
        },
    };
    if !devices
        .iter()
        .any(|device| device.udid == udid && device.booted)
    {
        boot(run, log, name, &udid, BOOT_FOR_LEASE)?;
    }
    Ok(Ok(udid))
}

/// The command that lists a host's simulator devices as `DEVICES` does on a
/// Mac, which fails as `DEVICES` does when Xcode's simulator does not run,
/// and prints nothing on Linux, which has no simulator.
const DEVICES_IF_ANY: &str =
    "if [ \"$(uname -s)\" = Darwin ]; then xcrun simctl list devices --json; fi";

/// The host's devices, with <run> as for `ready`, compared with the states
/// that <log> last saw; None for a Linux host, which has no simulator.
pub fn read_devices_if_any(
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    log: &Log,
) -> Result<Option<Vec<Device>>> {
    let read_at = std::time::SystemTime::now();
    let said = run(DEVICES_IF_ANY, "reading the host's simulator devices")?;
    if said.trim().is_empty() {
        return Ok(None);
    }
    compared(log, &said, read_at).map(Some)
}

/// The host's devices, with <run> as for `ready`, compared with the states
/// that <log> last saw (simulator_log.rs).
pub fn read_devices(
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    log: &Log,
) -> Result<Vec<Device>> {
    let read_at = std::time::SystemTime::now();
    let said = run(DEVICES, "reading the host's simulator devices")?;
    compared(log, &said, read_at)
}

/// The devices in <said>, what `DEVICES` printed at <read_at>, once <log>
/// has compared them with the states it last saw.
fn compared(log: &Log, said: &str, read_at: std::time::SystemTime) -> Result<Vec<Device>> {
    let listed = devices(said)?;
    log.saw(&listed, read_at)?;
    Ok(listed)
}

/// The host's devices that are booted, with <run> as for `ready`, compared
/// with the states that <log> last saw.
pub fn booted(run: &mut dyn FnMut(&str, &str) -> Result<String>, log: &Log) -> Result<Vec<Device>> {
    let listed = read_devices(run, log)?;
    Ok(listed.into_iter().filter(|device| device.booted).collect())
}

/// Boots the device <name>, whose id is <udid> and which is shut down, for
/// the run that leased it, and returns once it has booted and its
/// `launchd_sim` runs `NICE` below where it started, with <run> as for
/// `ready`, writing the change to <log> with <why>.
pub fn boot(
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    log: &Log,
    name: &str,
    udid: &str,
    why: &str,
) -> Result<()> {
    // The device's processes start under its `launchd_sim`, which launchd
    // starts, so they take its priority and not the step's: it runs
    // `NICE` below where it started (reservations.rs `NICE`; renice -n adds to
    // the current value), and the processes it starts later inherit that.
    log.change(Change::Boot, (name, udid), why, || {
        clear_wallpaper_store(run, name, udid)?;
        run(
            &format!(
                "xcrun simctl bootstatus {udid} -b && renice -n {} -p $(pgrep -f '[l]aunchd_sim.*'{udid})",
                crate::reservations::NICE,
                udid = sh_quote(udid)
            ),
            &format!("booting the simulator device {name}"),
        )
        .map(|_| ())
    })
}

/// The folder of a device's data that the iOS 27 simulator runtime fills with
/// wallpaper data on every boot, about 300 MB each time, and never clears:
/// 12 GB on one device. The runtime makes it again, so it is not worth keeping.
const WALLPAPER_STORE: &str = "Library/Application Support/PRBPosterExtensionDataStore";

/// Deletes the wallpaper store (`WALLPAPER_STORE`) from the data of the device
/// <name>, whose id is <udid>, with <run> as for `ready`, before `boot` boots
/// it. The data is read through the device's `data` link, which leads to the
/// builds root. A device that does not list as shut down keeps its data, since
/// a booted device writes there.
fn clear_wallpaper_store(
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    name: &str,
    udid: &str,
) -> Result<()> {
    let udid = sh_quote(udid);
    run(
        &format!(
            r#"udid={udid}
if xcrun simctl list devices | grep -F "($udid) (Shutdown)" > /dev/null; then
  rm -rf "$HOME/Library/Developer/CoreSimulator/Devices/$udid/data/{WALLPAPER_STORE}"
fi"#
        ),
        &format!("deleting the wallpaper store of the shut down simulator device {name}"),
    )
    .map(|_| ())
}

/// Ends every app of the device <name>, whose id is <udid>, with <run> as for
/// `ready`, when the step that ran in it ends: an app a step leaves running
/// keeps the memory it used in the booted device, which stays booted for the
/// next step, and an app a step leaves installed keeps its data container in
/// the device's data (157 of them held 3 GB). Each app of the device's
/// `launchctl list` that runs (the labels `UIKitApplication:<bundle id>[...]`)
/// goes to `simctl terminate`, and then each app of `simctl listapps` that is
/// not one of Apple's (a bundle id outside `com.apple.`) goes to `simctl
/// uninstall`, so the device keeps only the simulator's own processes and
/// apps.
pub fn end_apps(
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    name: &str,
    udid: &str,
) -> Result<()> {
    let udid = sh_quote(udid);
    // Each list is read first, so a failed read fails the script, and each
    // failed `terminate` or `uninstall` makes the script fail after the
    // others ran. `listapps` prints each app as `    "<bundle id>" = {` with
    // its keys, `ApplicationType = User;` among them, one level deeper.
    run(
        &format!(
            r#"apps=$(xcrun simctl spawn {udid} launchctl list) || exit 1
installed=$(xcrun simctl listapps {udid}) || exit 1
failed=0
for bundle in $(printf '%s\n' "$apps" | awk '$1 != "-" && $3 ~ /^UIKitApplication:/ {{print $3}}' | sed -E 's/^UIKitApplication:([^[]*).*/\1/'); do
  xcrun simctl terminate {udid} "$bundle" || failed=1
done
for bundle in $(printf '%s\n' "$installed" | awk '/^    [^ ].* = *\{{$/ {{id = $1; gsub(/"/, "", id)}} /^        ApplicationType = User;/ && id !~ /^com\.apple\./ {{print id}}'); do
  xcrun simctl uninstall {udid} "$bundle" || failed=1
done
exit $failed"#
        ),
        &format!("ending the apps of the simulator device {name}"),
    )
    .map(|_| ())
}

/// Why a run's lease boots a device it finds shut down.
const BOOT_FOR_LEASE: &str = "the run leased it and found it shut down";

/// Shuts down the device <name>, whose id is <udid>, because of <why>, with
/// <run> as for `ready`, writing the change to <log>.
pub fn shut_down(
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    log: &Log,
    (name, udid): (&str, &str),
    why: &str,
) -> Result<()> {
    log.change(Change::ShutDown, (name, udid), why, || {
        run(
            &format!("xcrun simctl shutdown {}", sh_quote(udid)),
            &format!("shutting down the simulator device {name}"),
        )
        .map(|_| ())
    })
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
    let delete_devices: Vec<String> = devices
        .iter()
        .filter(|device| {
            others.iter().any(|image| image.runtime == device.runtime)
                && kept.is_none_or(|kept| kept.runtime != device.runtime)
        })
        .map(|device| device.udid.clone())
        .collect();
    Setup {
        download: kept.is_none(),
        delete_devices,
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
/// its Xcode chooses for the SDK, checks that the host has it, moves the
/// data of each of builds' devices that keeps it in the home folder to
/// <root>, the host's builds root, by deleting and creating the device again
/// while the host's record holds it (reservations.rs `hold_free`), and then
/// removes the host's record of having no runtime it can use. When a run
/// leases such a device, or waits for one, setup moves the others and then
/// fails naming it, keeping the record, since a run on that device would
/// fail. Returns what it says about the host.
pub fn set_up(
    places: &crate::places::Places,
    name: &str,
    at_terminal: bool,
    root: &BuildsRoot,
    run: &mut dyn FnMut(&str, &str) -> Result<String>,
    sudo: &mut dyn FnMut(&str) -> Result<()>,
) -> Result<String> {
    let choice = xcode_choice(&run(MATCHES, "reading the iOS SDK of the host's Xcode")?)?;
    let build = indexed_build(
        &run(INDEX, "reading Apple's index of simulator runtimes")?,
        &choice.sdk_build,
    )?;
    let log = Log::new(places, name, "`builds host setup`");
    let devices = read_devices(run, &log)?;
    let plan = setup_plan(
        &images(&run(IMAGES, "reading the host's simulator runtime images")?)?,
        &devices,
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
        delete(
            run,
            &log,
            root,
            listed(&devices, udid),
            "it runs on another iOS runtime, which setup deletes",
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
    let runtime = match the_runtime(&run(RUNTIMES, "reading the host's simulator runtimes")?)? {
        Ok(runtime) if runtime.buildversion == build => runtime,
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
    };
    let kept = devices.iter().filter(|device| {
        device_number(&device.name).is_some()
            && device.runtime == runtime.identifier
            && !plan.delete_devices.contains(&device.udid)
    });
    let mut moved = Vec::new();
    let mut held = Vec::new();
    for device in kept {
        if is_linked(run, root, &device.name, &device.udid)? {
            continue;
        }
        // Held until the device is made again, at the end of this pass.
        let upkeep = crate::reservations::hold_free(
            places,
            name,
            "`builds host setup`, which moves the device's data to the build volume",
            std::slice::from_ref(&device.name),
            false,
        )?;
        if let Some((_, left)) = upkeep.left.first() {
            held.push(match left {
                crate::reservations::Left::Reserved(what) => {
                    format!("{} ({what} leases it)", device.name)
                }
                crate::reservations::Left::Leased => {
                    match crate::simulator_lock::holder(places, name, &device.name)? {
                        Some(holder) => format!("{} ({holder} leases it)", device.name),
                        None => format!(
                            "{} (processes of a run whose builds process ended lease it)",
                            device.name
                        ),
                    }
                }
            });
            continue;
        }
        delete(
            run,
            &log,
            root,
            device,
            "setup creates it again with its data on the build volume",
        )?;
        create(
            run,
            &log,
            root,
            (&device.name, &device.device_type, &runtime),
            "setup moves its data to the build volume",
        )?;
        moved.push(device.name.clone());
    }
    if !moved.is_empty() {
        did.push(format!(
            "moved the data of {} to the build volume",
            crate::text::and_list(&moved)
        ));
    }
    if !held.is_empty() {
        fail!(
            "{}{} still keeps the data of {} in the home folder, since a run uses each: run `builds host setup {name}` again once it ends",
            if did.is_empty() {
                String::new()
            } else {
                format!("setup {}, but ", did.join("; "))
            },
            crate::host::place(name),
            crate::text::and_list(&held)
        );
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
