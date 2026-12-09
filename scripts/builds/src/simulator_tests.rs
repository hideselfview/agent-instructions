use super::*;

const RUNTIME: &str = "com.apple.CoreSimulator.SimRuntime.iOS-27-2";
const PHONE: &str = "com.apple.CoreSimulator.SimDeviceType.iPhone-17";
const PAD: &str = "com.apple.CoreSimulator.SimDeviceType.iPad-Air-13-inch-M3";

/// What `simctl list runtimes --json` prints for runtimes of <platforms>, each
/// running the phone.
pub(crate) fn runtimes(platforms: &[(&str, &str, &str)]) -> String {
    let runtimes: Vec<String> = platforms
        .iter()
        .map(|(platform, version, build)| {
            format!(
                r#"{{"isAvailable": true, "version": "{version}", "buildversion": "{build}", "identifier": "com.apple.CoreSimulator.SimRuntime.{platform}-{dashed}", "platform": "{platform}", "name": "{platform} {version}", "supportedDeviceTypes": [{{"name": "iPhone 17", "identifier": "{PHONE}", "productFamily": "iPhone"}}]}}"#,
                dashed = version.replace('.', "-")
            )
        })
        .collect();
    format!(r#"{{"runtimes": [{}]}}"#, runtimes.join(","))
}

/// What `simctl runtime match list -j` prints when the host's Xcode, whose
/// iOS SDK is 24B8118, chose the runtime build <chosen>.
pub(crate) fn matches(chosen: &str) -> String {
    format!(
        r#"{{"appletvos27.2": {{"chosenRuntimeBuild": "24K122", "platform": "com.apple.platform.appletvos", "sdkBuild": "24K122"}}, "iphoneos27.2": {{"chosenRuntimeBuild": "{chosen}", "defaultBuild": "24B8118", "platform": "com.apple.platform.iphoneos", "sdkBuild": "24B8118", "sdkVersion": "27.2"}}}}"#
    )
}

fn device(udid: &str, name: &str, device_type: &str, runtime: &str) -> Device {
    Device {
        udid: udid.to_string(),
        name: name.to_string(),
        device_type: device_type.to_string(),
        runtime: runtime.to_string(),
        booted: false,
    }
}

#[test]
fn the_host_has_one_ios_runtime_or_a_reason_it_cannot_run_the_simulator() {
    let one = the_runtime(&runtimes(&[
        ("iOS", "27.2", "23C55"),
        ("watchOS", "26.0", "23R1"),
    ]))
    .unwrap()
    .unwrap();
    assert_eq!(
        (one.buildversion.as_str(), one.identifier.as_str()),
        ("23C55", RUNTIME)
    );
    assert!(one.runs(PHONE) && !one.runs(PAD));
    assert_eq!(
        the_runtime(&runtimes(&[])).unwrap(),
        Err(Unusable::NoRuntime)
    );
    assert_eq!(
        the_runtime(&runtimes(&[
            ("iOS", "18.5", "22F77"),
            ("iOS", "27.2", "23C55")
        ]))
        .unwrap(),
        Err(Unusable::SeveralRuntimes(vec![
            "iOS 18.5".to_string(),
            "iOS 27.2".to_string()
        ]))
    );
    assert!(the_runtime("no json").is_err());
}

#[test]
fn devices_are_read_with_the_runtime_they_run_on() {
    let said = format!(
        r#"{{"devices": {{"{RUNTIME}": [{{"udid": "A1", "name": "builds", "deviceTypeIdentifier": "{PHONE}", "state": "Shutdown", "isAvailable": true}}], "com.apple.CoreSimulator.SimRuntime.iOS-18-5": []}}}}"#
    );
    assert_eq!(
        devices(&said).unwrap(),
        [device("A1", "builds", PHONE, RUNTIME)]
    );
}

#[test]
fn builds_uses_the_leased_device_when_it_fits() {
    let devices = [
        device("MINE", "iPhone 17", PHONE, RUNTIME),
        device("A2", "builds-2", PHONE, RUNTIME),
        device("A1", "builds-1", PHONE, RUNTIME),
    ];
    assert_eq!(
        plan(&devices, "builds-1", RUNTIME, PHONE),
        Plan {
            delete: vec![],
            device: UseOrCreate::Use("A1".to_string())
        }
    );
}

#[test]
fn builds_creates_the_leased_device_when_the_host_has_none() {
    let devices = [
        device("MINE", "iPhone 17", PHONE, RUNTIME),
        device("A1", "builds-1", PHONE, RUNTIME),
    ];
    assert_eq!(
        plan(&devices, "builds-2", RUNTIME, PHONE),
        Plan {
            delete: vec![],
            device: UseOrCreate::Create
        }
    );
}

#[test]
fn builds_replaces_the_leased_device_when_its_type_or_runtime_differs() {
    let other_runtime = "com.apple.CoreSimulator.SimRuntime.iOS-18-5";
    for wrong in [
        device("A1", "builds-1", PAD, RUNTIME),
        device("A1", "builds-1", PHONE, other_runtime),
    ] {
        let devices = [
            device("MINE", "builds-not", PAD, other_runtime),
            device("A2", "builds-2", PAD, RUNTIME),
            wrong,
        ];
        assert_eq!(
            plan(&devices, "builds-1", RUNTIME, PHONE),
            Plan {
                delete: vec!["A1".to_string()],
                device: UseOrCreate::Create
            }
        );
    }
}

#[test]
fn a_run_with_no_device_type_fails_on_a_host_with_no_device_of_builds() {
    let mut run = |script: &str, _: &str| -> Result<String> {
        Ok(match script {
            RUNTIMES => runtimes(&[("iOS", "27.2", "23C55")]),
            MATCHES => matches("23C55"),
            DEVICES => format!(
                r#"{{"devices": {{"{RUNTIME}": [{{"udid": "MINE", "name": "iPhone 17", "deviceTypeIdentifier": "{PHONE}", "state": "Shutdown"}}]}}}}"#
            ),
            other => panic!("builds touched a device: {other}"),
        })
    };
    let scratch = crate::testing::Scratch::new("simulator-none-of-builds");
    let error = ready_as_it_is(
        &mut run,
        &Log::new(&scratch.places(), "local", "a test"),
        &BuildsRoot::here(std::path::Path::new("/V")),
        "builds-1",
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("no simulator device of builds on iOS 27.2"),
        "{error}"
    );
    assert!(error.contains("builds app-build"), "{error}");
}

#[test]
fn ready_names_a_runtime_that_runs_no_device_of_the_type() {
    let scratch = crate::testing::Scratch::new("simulator-no-type");
    let mut run = |script: &str, _: &str| -> Result<String> {
        Ok(match script {
            RUNTIMES => runtimes(&[("iOS", "27.2", "23C55")]),
            MATCHES => matches("23C55"),
            other => panic!("builds touched a device: {other}"),
        })
    };
    assert_eq!(
        ready(
            &mut run,
            &Log::new(&scratch.places(), "local", "a test"),
            &BuildsRoot::here(std::path::Path::new("/V")),
            "builds-1",
            PAD
        )
        .unwrap(),
        Err(Unusable::NoDeviceType {
            runtime: "iOS 27.2".to_string(),
            device_type: PAD.to_string()
        })
    );
}

#[test]
fn ready_refuses_a_runtime_that_is_not_the_build_the_hosts_xcode_chose() {
    let scratch = crate::testing::Scratch::new("simulator-other-build");
    let mut run = |script: &str, _: &str| -> Result<String> {
        Ok(match script {
            RUNTIMES => runtimes(&[("iOS", "27.2", "24B91016s")]),
            MATCHES => matches("24B8117"),
            other => panic!("builds touched a device: {other}"),
        })
    };
    let unusable = ready(
        &mut run,
        &Log::new(&scratch.places(), "local", "a test"),
        &BuildsRoot::here(std::path::Path::new("/V")),
        "builds-1",
        PHONE,
    )
    .unwrap()
    .unwrap_err();
    assert_eq!(
        unusable.words(),
        "its iOS simulator runtime is iOS 27.2 (24B91016s), not the build 24B8117 its Xcode chose"
    );
}

/// What `INDEX` prints, cut to the iOS 27.2 SDKs' mappings that Apple's
/// index listed on 2026-11-28.
const INDEX_SAID: &str = r#"{"sdkToSimulatorMappings": [
    {"sdkBuildUpdate": "24B113", "groupTag": "iphoneos-simgroup-sdk-24B113", "affinity": "preferred", "sdkIdentifier": "iphoneos27.2", "simulatorBuildUpdate": "24B114"},
    {"sdkBuildUpdate": "24B113", "groupTag": "none", "sdkIdentifier": "iphoneos27.2", "simulatorBuildUpdate": "24B91014"},
    {"sdkBuildUpdate": "24K122", "simulatorBuildUpdate": "24K150", "sdkIdentifier": "appletvos27.2"},
    {"sdkBuildUpdate": "24B5089g", "simulatorBuildUpdate": "24B5089g", "sdkIdentifier": "iphoneos27.2"},
    {"sdkBuildUpdate": "24B8118", "groupTag": "iphoneos-simgroup-sdk-24B8118", "affinity": "preferred", "sdkIdentifier": "iphoneos27.2", "simulatorBuildUpdate": "24B8117"},
    {"sdkBuildUpdate": "24B8118", "groupTag": "iphoneos-simgroup-sdk-24B8118", "sdkIdentifier": "iphoneos27.2", "simulatorBuildUpdate": "24B91016s"},
    {"sdkBuildUpdate": "24C1", "sdkIdentifier": "iphoneos27.3", "simulatorBuildUpdate": "24C2"},
    {"sdkBuildUpdate": "24C1", "sdkIdentifier": "iphoneos27.3", "simulatorBuildUpdate": "24C3"}
], "version": "2"}"#;

#[test]
fn the_index_names_the_preferred_runtime_build_of_an_sdk_or_its_one_build() {
    assert_eq!(indexed_build(INDEX_SAID, "24B8118").unwrap(), "24B8117");
    assert_eq!(indexed_build(INDEX_SAID, "24B5089g").unwrap(), "24B5089g");
    // The tvOS SDK's build names no iOS runtime.
    let none = indexed_build(INDEX_SAID, "24K122").unwrap_err().text();
    assert!(none.contains("no runtime for the iOS SDK 24K122"), "{none}");
    let several = indexed_build(INDEX_SAID, "24C1").unwrap_err().text();
    assert!(several.contains("24C2, 24C3"), "{several}");
}

fn image(id: &str, build: &str, runtime: &str, platform: &str) -> Image {
    Image {
        identifier: id.to_string(),
        build: build.to_string(),
        runtime: runtime.to_string(),
        platform: platform.to_string(),
    }
}

const OLD_RUNTIME: &str = "com.apple.CoreSimulator.SimRuntime.iOS-18-5";
const PHONES: &str = "com.apple.platform.iphonesimulator";

#[test]
fn setup_keeps_the_runtime_of_the_hosts_xcode_and_deletes_the_others_with_their_devices() {
    let images = [
        image("OLD", "22F77", OLD_RUNTIME, PHONES),
        image("NEW", "24B8117", RUNTIME, PHONES),
        image(
            "WATCH",
            "23R1",
            "watch",
            "com.apple.platform.watchsimulator",
        ),
    ];
    let devices = [
        device("D1", "iPhone 16", PHONE, OLD_RUNTIME),
        device("D2", "builds-1", PHONE, RUNTIME),
    ];
    assert_eq!(
        setup_plan(&images, &devices, "24B8117"),
        Setup {
            download: false,
            delete_devices: vec!["D1".to_string()],
            delete_images: vec!["OLD".to_string()],
        }
    );
    assert_eq!(
        setup_plan(&images[..1], &devices, "24B8117"),
        Setup {
            download: true,
            delete_devices: vec!["D1".to_string()],
            delete_images: vec!["OLD".to_string()],
        }
    );
}

#[test]
fn setup_keeps_the_devices_on_the_runtime_id_that_another_build_shares() {
    // Two builds of iOS 27.2 have the same runtime id.
    let images = [
        image("FALLBACK", "24B91016s", RUNTIME, PHONES),
        image("NAMED", "24B8117", RUNTIME, PHONES),
    ];
    let devices = [device("D2", "builds-1", PHONE, RUNTIME)];
    assert_eq!(
        setup_plan(&images, &devices, "24B8117"),
        Setup {
            download: false,
            delete_devices: vec![],
            delete_images: vec!["FALLBACK".to_string()],
        }
    );
}

/// A host whose Xcode has the iOS SDK 24B8118 and chose the runtime build
/// 24B8118, which no runtime has, before setup, and which has the runtimes
/// <runtimes_after> once setup's sudo step has run. Runs `set_up` on it and
/// returns what it said or why it failed, and the scripts it ran.
fn set_up_host(
    places: &crate::places::Places,
    at_terminal: bool,
    runtimes_after: &str,
) -> (Result<String>, Vec<String>) {
    let asked = std::cell::RefCell::new(Vec::new());
    let chosen = std::cell::RefCell::new("24B8118".to_string());
    let mut sudo = |script: &str| -> Result<()> {
        asked.borrow_mut().push(format!("sudo: {script}"));
        Ok(())
    };
    let mut run = |script: &str, _: &str| -> Result<String> {
        asked.borrow_mut().push(script.to_string());
        Ok(match script {
            MATCHES => matches(&chosen.borrow()),
            INDEX => INDEX_SAID.to_string(),
            IMAGES => "{}".to_string(),
            DEVICES => r#"{"devices": {}}"#.to_string(),
            RUNTIMES => runtimes_after.to_string(),
            "xcrun simctl runtime match set 'iphoneos27.2' '24B8117'" => {
                *chosen.borrow_mut() = "24B8117".to_string();
                String::new()
            }
            other => panic!("ran {other}"),
        })
    };
    let said = set_up(
        places,
        crate::host::LOCAL,
        at_terminal,
        &BuildsRoot::here(std::path::Path::new("/V")),
        &mut run,
        &mut sudo,
    );
    (said, asked.into_inner())
}

#[test]
fn setup_installs_the_runtime_build_xcode_names_through_sudo_and_clears_the_hosts_record() {
    let scratch = crate::testing::Scratch::new("simulator-setup");
    let places = scratch.places();
    std::fs::create_dir_all(&places.home).unwrap();
    crate::host::record_refusal(
        &places,
        crate::host::Refused::AppBuilds(crate::host::AppFault::Simulator),
        crate::host::LOCAL,
        "it has no iOS simulator runtime",
    )
    .unwrap();
    let (said, asked) = set_up_host(&places, true, &runtimes(&[("iOS", "27.2", "24B8117")]));
    assert_eq!(
        said.unwrap(),
        "installed the iOS simulator runtime 24B8117; set 24B8117 as the runtime its Xcode chooses for iphoneos27.2"
    );
    assert!(
        asked.contains(
            &"sudo: sudo xcodebuild -downloadPlatform iOS -buildVersion '24B8117'".to_string()
        ),
        "{asked:?}"
    );
    assert!(crate::host::refusals(&places).unwrap().is_empty());
}

#[test]
fn setup_fails_naming_the_build_when_the_download_installs_another() {
    // xcodebuild installs another build of the same iOS version when the
    // download of the build it was asked for fails.
    let scratch = crate::testing::Scratch::new("simulator-setup-fallback");
    let places = scratch.places();
    let (said, _) = set_up_host(&places, true, &runtimes(&[("iOS", "27.2", "24B91016s")]));
    let error = said.unwrap_err().text();
    assert!(
        error.contains("iOS 27.2 (24B91016s) after setup, not the build 24B8117"),
        "{error}"
    );
}

#[test]
fn setup_with_no_one_at_the_terminal_names_the_command_to_run() {
    let scratch = crate::testing::Scratch::new("simulator-setup-away");
    let places = scratch.places();
    let (said, asked) = set_up_host(&places, false, &runtimes(&[]));
    let error = said.unwrap_err().text();
    assert!(error.contains(&download("24B8117")), "{error}");
    assert!(
        !asked.iter().any(|script| script.starts_with("sudo: ")),
        "{asked:?}"
    );
}

/// A host in <scratch> whose `xcrun` stands in for simctl's create, delete
/// and bootstatus, as CoreSimulator lays out the default device set: create
/// makes the device folder `NEW` with a data folder that holds one file,
/// writes the name and type it was given to `created` in the home folder and
/// prints the id, delete removes the device's folder, and bootstatus leaves
/// `booted-<id>` in the home folder. Returns this Mac's
/// builds root there and a run that answers the listings with <runtimes>,
/// <matches> and <devices> and runs every other script in sh on the host.
fn fake_host(
    scratch: &crate::testing::Scratch,
    devices: String,
) -> (BuildsRoot, impl FnMut(&str, &str) -> Result<String>) {
    let places = scratch.places();
    let bin = scratch.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&places.home).unwrap();
    let xcrun = bin.join("xcrun");
    crate::testing::executable(
        &xcrun,
        r#"#!/bin/sh
devices="$HOME/Library/Developer/CoreSimulator/Devices"
case "$2" in
create) if [ -f "$HOME/create-says" ]; then cat "$HOME/create-says"; exit 0; fi
  mkdir -p "$devices/NEW/data" && echo app > "$devices/NEW/data/app" && echo "$3 $4" > "$HOME/created" && echo NEW ;;
delete) rm -rf "$devices/$3" ;;
bootstatus) touch "$HOME/booted-$3" ;;
list) cat "$HOME/list-says" ;;
*) exit 1 ;;
esac
"#,
    );
    // The device's `launchd_sim`, and the renice of it that boot asks for.
    crate::testing::executable(&bin.join("pgrep"), "#!/bin/sh\necho 4242\n");
    crate::testing::executable(
        &bin.join("renice"),
        "#!/bin/sh\necho \"$@\" >> \"$HOME/reniced\"\n",
    );
    let home = places.home.clone();
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let run = move |script: &str, what: &str| -> Result<String> {
        Ok(match script {
            RUNTIMES => runtimes(&[("iOS", "27.2", "24B8117")]),
            MATCHES => matches("24B8117"),
            DEVICES => devices.clone(),
            INDEX => INDEX_SAID.to_string(),
            IMAGES => format!(
                r#"{{"NEW": {{"identifier": "NEW", "build": "24B8117", "runtimeIdentifier": "{RUNTIME}", "platformIdentifier": "{PHONES}"}}}}"#
            ),
            script => {
                let mut command = std::process::Command::new("sh");
                command
                    .args(["-c", script])
                    .env("HOME", &home)
                    .env("PATH", &path);
                crate::host::output_of(command, what).map_err(crate::fail::Fail::Message)?
            }
        })
    };
    (BuildsRoot::here(&places.root), run)
}

/// The device folder of <udid> in <scratch>'s home.
fn device_folder(scratch: &crate::testing::Scratch, udid: &str) -> std::path::PathBuf {
    scratch
        .places()
        .home
        .join("Library/Developer/CoreSimulator/Devices")
        .join(udid)
}

/// Gives <scratch>'s host the device folder <udid> with its data in the
/// builds root, linked from the device folder, as builds creates it.
fn linked_device(scratch: &crate::testing::Scratch, udid: &str) {
    let data = scratch.places().root.join(DATA_FOLDER).join(udid);
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(device_folder(scratch, udid)).unwrap();
    std::os::unix::fs::symlink(&data, device_folder(scratch, udid).join("data")).unwrap();
}

/// Gives <scratch>'s host the device folder <udid> with its data in the
/// home folder, as `simctl create` leaves it.
fn home_device(scratch: &crate::testing::Scratch, udid: &str) {
    std::fs::create_dir_all(device_folder(scratch, udid).join("data")).unwrap();
}

#[test]
fn a_device_builds_creates_keeps_its_data_in_the_builds_root_and_deleting_it_deletes_the_data() {
    let scratch = crate::testing::Scratch::new("simulator-data");
    linked_device(&scratch, "OLD");
    let (root, mut run) = fake_host(
        &scratch,
        format!(
            r#"{{"devices": {{"{RUNTIME}": [{{"udid": "OLD", "name": "builds-2", "deviceTypeIdentifier": "{PAD}", "state": "Shutdown"}}]}}}}"#
        ),
    );
    assert_eq!(
        ready(
            &mut run,
            &Log::new(&scratch.places(), "local", "a test"),
            &root,
            "builds-2",
            PHONE
        )
        .unwrap(),
        Ok("NEW".to_string())
    );
    let data = scratch.places().root.join(DATA_FOLDER);
    assert_eq!(
        std::fs::read_link(device_folder(&scratch, "NEW").join("data")).unwrap(),
        data.join("NEW")
    );
    assert!(data.join("NEW/app").is_file());
    assert!(!data.join("OLD").exists());
    assert!(!device_folder(&scratch, "OLD").exists());
    assert!(scratch.places().home.join("booted-NEW").exists());
    let reniced = std::fs::read_to_string(scratch.places().home.join("reniced")).unwrap();
    assert_eq!(
        reniced, "-n 5 -p 4242\n",
        "the device's launchd_sim runs at +5"
    );
}

#[test]
fn a_second_step_uses_the_device_the_first_left_booted_with_no_boot() {
    let scratch = crate::testing::Scratch::new("simulator-warm");
    linked_device(&scratch, "WARM");
    let (root, mut run) = fake_host(
        &scratch,
        format!(
            r#"{{"devices": {{"{RUNTIME}": [{{"udid": "WARM", "name": "builds-1", "deviceTypeIdentifier": "{PHONE}", "state": "Booted"}}]}}}}"#
        ),
    );
    assert_eq!(
        ready(
            &mut run,
            &Log::new(&scratch.places(), "local", "a test"),
            &root,
            "builds-1",
            PHONE
        )
        .unwrap(),
        Ok("WARM".to_string())
    );
    assert!(!scratch.places().home.join("booted-WARM").exists());
}

#[test]
fn a_device_that_is_shut_down_is_booted() {
    let scratch = crate::testing::Scratch::new("simulator-cold");
    linked_device(&scratch, "COLD");
    let (root, mut run) = fake_host(
        &scratch,
        format!(
            r#"{{"devices": {{"{RUNTIME}": [{{"udid": "COLD", "name": "builds-1", "deviceTypeIdentifier": "{PHONE}", "state": "Shutdown"}}]}}}}"#
        ),
    );
    assert_eq!(
        ready(
            &mut run,
            &Log::new(&scratch.places(), "local", "a test"),
            &root,
            "builds-1",
            PHONE
        )
        .unwrap(),
        Ok("COLD".to_string())
    );
    assert!(scratch.places().home.join("booted-COLD").exists());
}

#[test]
fn the_booted_devices_are_the_ones_the_listing_says_are() {
    let said = format!(
        r#"{{"devices": {{"{RUNTIME}": [{{"udid": "A", "name": "builds-1", "deviceTypeIdentifier": "{PHONE}", "state": "Booted"}}, {{"udid": "B", "name": "builds-2", "deviceTypeIdentifier": "{PHONE}", "state": "Shutdown"}}]}}}}"#
    );
    let mut run = |_: &str, _: &str| -> Result<String> { Ok(said.clone()) };
    let scratch = crate::testing::Scratch::new("simulator-booted");
    let places = scratch.places();
    let log = Log::new(&places, "local", "a test");
    let booted: Vec<String> = booted(&mut run, &log)
        .unwrap()
        .into_iter()
        .map(|device| device.name)
        .collect();
    assert_eq!(booted, ["builds-1"]);
}

#[test]
fn a_run_with_no_device_type_boots_the_leased_device_as_it_is() {
    let scratch = crate::testing::Scratch::new("simulator-as-it-is");
    linked_device(&scratch, "OURS");
    let (root, mut run) = fake_host(
        &scratch,
        format!(
            r#"{{"devices": {{"{RUNTIME}": [{{"udid": "MINE", "name": "iPhone 17", "deviceTypeIdentifier": "{PHONE}", "state": "Shutdown"}}, {{"udid": "OTHER", "name": "builds-1", "deviceTypeIdentifier": "{PAD}", "state": "Shutdown"}}, {{"udid": "OURS", "name": "builds-2", "deviceTypeIdentifier": "{PAD}", "state": "Shutdown"}}]}}}}"#
        ),
    );
    assert_eq!(
        ready_as_it_is(
            &mut run,
            &Log::new(&scratch.places(), "local", "a test"),
            &root,
            "builds-2"
        )
        .unwrap(),
        Ok("OURS".to_string())
    );
    assert!(scratch.places().home.join("booted-OURS").exists());
    assert!(!scratch.places().home.join("created").exists());
}

#[test]
fn a_run_with_no_device_type_creates_the_leased_device_of_the_type_of_another_of_builds() {
    let scratch = crate::testing::Scratch::new("simulator-as-another");
    let (root, mut run) = fake_host(
        &scratch,
        format!(
            r#"{{"devices": {{"{RUNTIME}": [{{"udid": "OLD", "name": "builds", "deviceTypeIdentifier": "{PHONE}", "state": "Shutdown"}}, {{"udid": "ONE", "name": "builds-1", "deviceTypeIdentifier": "{PAD}", "state": "Shutdown"}}]}}}}"#
        ),
    );
    assert_eq!(
        ready_as_it_is(
            &mut run,
            &Log::new(&scratch.places(), "local", "a test"),
            &root,
            "builds-2"
        )
        .unwrap(),
        Ok("NEW".to_string())
    );
    let home = scratch.places().home;
    assert_eq!(
        std::fs::read_to_string(home.join("created")).unwrap(),
        format!("builds-2 {PAD}\n")
    );
    assert!(home.join("booted-NEW").exists());
}

#[test]
fn a_run_fails_naming_its_device_when_the_devices_data_is_in_the_home_folder() {
    let scratch = crate::testing::Scratch::new("simulator-data-home");
    home_device(&scratch, "ONE");
    let (root, mut run) = fake_host(
        &scratch,
        format!(
            r#"{{"devices": {{"{RUNTIME}": [{{"udid": "ONE", "name": "builds-1", "deviceTypeIdentifier": "{PHONE}", "state": "Shutdown"}}]}}}}"#
        ),
    );
    let in_home = Unusable::DataInHome {
        device: "builds-1".to_string(),
    };
    assert_eq!(
        ready(
            &mut run,
            &Log::new(&scratch.places(), "local", "a test"),
            &root,
            "builds-1",
            PHONE
        )
        .unwrap(),
        Err(in_home.clone())
    );
    assert_eq!(
        ready_as_it_is(
            &mut run,
            &Log::new(&scratch.places(), "local", "a test"),
            &root,
            "builds-1"
        )
        .unwrap(),
        Err(in_home.clone())
    );
    assert!(device_folder(&scratch, "ONE").join("data").is_dir());
    assert!(in_home.words().contains("builds host setup"));
}

#[test]
fn setup_moves_the_data_of_each_device_no_run_holds_and_fails_naming_a_leased_one() {
    let scratch = crate::testing::Scratch::new("simulator-data-setup");
    let places = scratch.places();
    home_device(&scratch, "ONE");
    home_device(&scratch, "TWO");
    let (root, mut run) = fake_host(
        &scratch,
        format!(
            r#"{{"devices": {{"{RUNTIME}": [{{"udid": "ONE", "name": "builds-1", "deviceTypeIdentifier": "{PHONE}", "state": "Shutdown"}}, {{"udid": "TWO", "name": "builds-2", "deviceTypeIdentifier": "{PAD}", "state": "Shutdown"}}]}}}}"#
        ),
    );
    // A run holds builds-2.
    let _second = crate::simulator_lock::try_take(
        &places,
        crate::host::LOCAL,
        "builds-2",
        "demo's ios-2, step shots",
        crate::simulator_lock::LeaseFor::Run,
    )
    .unwrap()
    .unwrap();
    crate::host::record_refusal(
        &places,
        crate::host::Refused::AppBuilds(crate::host::AppFault::Simulator),
        crate::host::LOCAL,
        "its simulator device builds-2 keeps its data in the home folder",
    )
    .unwrap();
    let error = set_up(
        &places,
        crate::host::LOCAL,
        true,
        &root,
        &mut run,
        &mut |script| panic!("ran sudo {script}"),
    )
    .unwrap_err()
    .text();
    assert!(
        error.contains("moved the data of builds-1 to the build volume"),
        "{error}"
    );
    assert!(
        error.contains("builds-2 (demo's ios-2, step shots leases it)"),
        "{error}"
    );
    assert!(error.contains("builds host setup local"), "{error}");
    assert_eq!(crate::host::refusals(&places).unwrap().len(), 1);
    assert!(!device_folder(&scratch, "ONE").exists());
    assert_eq!(
        std::fs::read_link(device_folder(&scratch, "NEW").join("data")).unwrap(),
        places.root.join(DATA_FOLDER).join("NEW")
    );
    assert!(device_folder(&scratch, "TWO").join("data").is_dir());
}

#[test]
fn a_create_that_prints_no_device_id_fails_naming_what_simctl_printed_and_moves_nothing() {
    for said in ["", "two words\n", "\n"] {
        let scratch = crate::testing::Scratch::new("simulator-create-no-id");
        let (root, mut run) = fake_host(&scratch, r#"{"devices": {}}"#.to_string());
        std::fs::write(scratch.places().home.join("create-says"), said).unwrap();
        let error = ready(
            &mut run,
            &Log::new(&scratch.places(), "local", "a test"),
            &root,
            "builds-1",
            PHONE,
        )
        .unwrap_err()
        .text();
        assert!(
            error.contains(&format!(
                "xcrun simctl create printed '{}', which is no device id",
                said.trim()
            )),
            "{said:?}: {error}"
        );
        assert!(!scratch.places().root.join(DATA_FOLDER).exists());
    }
}

/// A host in <scratch> whose `xcrun` stands in for `simctl spawn ... launchctl
/// list` (two running apps and a system service), `listapps` (two Apple apps,
/// one of them with a data container, and two apps a step installed, one
/// with a bundle id that has no dot) and `terminate` and `uninstall`, which
/// log their bundle id to `terminated` and `uninstalled` in the home folder,
/// and fail for a bundle id in `fails`. Returns a run that runs every script
/// in sh on the host.
fn fake_apps_host(
    scratch: &crate::testing::Scratch,
) -> impl FnMut(&str, &str) -> Result<String> + use<> {
    let places = scratch.places();
    let bin = scratch.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&places.home).unwrap();
    crate::testing::executable(
        &bin.join("xcrun"),
        r#"#!/bin/sh
case "$2" in
spawn) printf '%s\n' 'PID	Status	Label' '-	0	com.apple.backboardd' '311	0	UIKitApplication:fm.test.App[0x1]' '312	0	UIKitApplication:fm.test.Runner[0x2]' ;;
listapps) cat <<'APPS'
{
    "com.apple.Preferences" =     {
        ApplicationType = System;
        CFBundleIdentifier = "com.apple.Preferences";
    };
    "com.apple.mobilesafari" =     {
        ApplicationType = User;
        DataContainer = "file:///data/Containers/Data/Application/X/";
    };
    "fm.test.App" =     {
        ApplicationType = User;
        GroupContainers =         {
            "group.fm.test" = "file:///data/Containers/Shared/AppGroup/Y/";
        };
    };
    Runner =     {
        ApplicationType = User;
    };
}
APPS
;;
terminate) echo "$4" >> "$HOME/terminated" ;;
uninstall) echo "$4" >> "$HOME/uninstalled"; [ "$4" != "$(cat "$HOME/fails" 2>/dev/null)" ] ;;
*) exit 1 ;;
esac
"#,
    );
    let home = places.home.clone();
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    move |script: &str, what: &str| -> Result<String> {
        let mut command = std::process::Command::new("sh");
        command
            .args(["-c", script])
            .env("HOME", &home)
            .env("PATH", &path);
        crate::host::output_of(command, what).map_err(crate::fail::Fail::Message)
    }
}

/// A step's end terminates each app that runs in its device and uninstalls
/// each app of `listapps` that is not Apple's, and nothing else.
#[test]
fn a_steps_end_terminates_and_uninstalls_the_apps_of_its_device() {
    let scratch = crate::testing::Scratch::new("simulator-end-apps");
    let mut run = fake_apps_host(&scratch);
    end_apps(&mut run, "builds-2", "UDID-2").unwrap();
    let home = scratch.places().home;
    let said = |file: &str| std::fs::read_to_string(home.join(file)).unwrap();
    assert_eq!(said("terminated"), "fm.test.App\nfm.test.Runner\n");
    assert_eq!(said("uninstalled"), "fm.test.App\nRunner\n");
}

/// A failed uninstall fails the end after the other apps went, naming the
/// device.
#[test]
fn a_failed_uninstall_fails_the_end_after_the_other_apps_went() {
    let scratch = crate::testing::Scratch::new("simulator-end-apps-fails");
    let mut run = fake_apps_host(&scratch);
    std::fs::write(scratch.places().home.join("fails"), "fm.test.App\n").unwrap();
    let error = end_apps(&mut run, "builds-2", "UDID-2").unwrap_err().text();
    assert!(error.contains("builds-2"), "{error}");
    let uninstalled = std::fs::read_to_string(scratch.places().home.join("uninstalled")).unwrap();
    assert_eq!(uninstalled, "fm.test.App\nRunner\n");
}

/// A failed read of the installed apps fails the end before anything ends.
#[test]
fn a_failed_listing_ends_nothing_and_fails() {
    let scratch = crate::testing::Scratch::new("simulator-end-apps-list");
    let mut run = fake_apps_host(&scratch);
    let bin = scratch.dir.join("bin");
    crate::testing::executable(
        &bin.join("xcrun"),
        "#!/bin/sh\n[ \"$2\" = spawn ] && echo '-\t0\tcom.apple.x' && exit 0\nexit 1\n",
    );
    assert!(end_apps(&mut run, "builds-2", "UDID-2").is_err());
    assert!(!scratch.places().home.join("uninstalled").exists());
}

/// Makes the data of device <udid> in <scratch>'s home, with a file of the
/// wallpaper store and a file beside it, and makes `xcrun simctl list devices`
/// say <state> of the device.
fn device_with_wallpaper_store(scratch: &crate::testing::Scratch, udid: &str, state: &str) {
    let data = device_folder(scratch, udid).join("data/Library/Application Support");
    std::fs::create_dir_all(data.join("PRBPosterExtensionDataStore/posters")).unwrap();
    std::fs::write(
        data.join("PRBPosterExtensionDataStore/posters/a"),
        "wallpaper",
    )
    .unwrap();
    std::fs::write(data.join("keep"), "kept").unwrap();
    std::fs::write(
        scratch.places().home.join("list-says"),
        format!("== Devices ==\n    builds-1 ({udid}) ({state}) \n"),
    )
    .unwrap();
}

/// A boot deletes the wallpaper store of a device that lists as shut down,
/// before it boots, and keeps the device's other data.
#[test]
fn a_boot_deletes_the_wallpaper_store_of_the_shut_down_device_first() {
    let scratch = crate::testing::Scratch::new("simulator-boot-wallpaper");
    let (_, mut run) = fake_host(&scratch, r#"{"devices": {}}"#.to_string());
    device_with_wallpaper_store(&scratch, "UD", "Shutdown");
    let places = scratch.places();
    let log = Log::new(&places, "local", "a test");
    boot(&mut run, &log, "builds-1", "UD", "a test").unwrap();
    let data = device_folder(&scratch, "UD").join("data/Library/Application Support");
    assert!(!data.join("PRBPosterExtensionDataStore").exists());
    assert!(data.join("keep").is_file());
    assert!(scratch.places().home.join("booted-UD").exists());
}

/// A device that does not list as shut down keeps its data.
#[test]
fn a_boot_leaves_the_data_of_a_device_that_is_not_shut_down() {
    let scratch = crate::testing::Scratch::new("simulator-boot-wallpaper-booted");
    let (_, mut run) = fake_host(&scratch, r#"{"devices": {}}"#.to_string());
    device_with_wallpaper_store(&scratch, "UD", "Booted");
    let places = scratch.places();
    let log = Log::new(&places, "local", "a test");
    boot(&mut run, &log, "builds-1", "UD", "a test").unwrap();
    let data = device_folder(&scratch, "UD").join("data/Library/Application Support");
    assert!(data.join("PRBPosterExtensionDataStore/posters/a").is_file());
}
