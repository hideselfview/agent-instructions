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
fn ready_makes_boots_and_names_the_device_on_the_host() {
    let mut asked = Vec::new();
    let mut run = |script: &str, _: &str| -> Result<String> {
        asked.push(script.to_string());
        Ok(match script {
            RUNTIMES => runtimes(&[("iOS", "27.2", "23C55")]),
            MATCHES => matches("23C55"),
            DEVICES => format!(
                r#"{{"devices": {{"{RUNTIME}": [{{"udid": "OLD", "name": "builds-2", "deviceTypeIdentifier": "{PAD}"}}]}}}}"#
            ),
            script if script.starts_with("xcrun simctl create") => "NEW\n".to_string(),
            _ => String::new(),
        })
    };
    assert_eq!(
        ready(&mut run, "builds-2", PHONE).unwrap(),
        Ok("NEW".to_string())
    );
    assert_eq!(
        asked,
        [
            RUNTIMES.to_string(),
            MATCHES.to_string(),
            DEVICES.to_string(),
            "xcrun simctl delete 'OLD'".to_string(),
            format!("xcrun simctl create 'builds-2' '{PHONE}' '{RUNTIME}'"),
            "xcrun simctl bootstatus 'NEW' -b".to_string(),
        ]
    );
}

#[test]
fn a_run_with_no_device_type_boots_the_leased_device_as_it_is() {
    let mut asked = Vec::new();
    let mut run = |script: &str, _: &str| -> Result<String> {
        asked.push(script.to_string());
        Ok(match script {
            RUNTIMES => runtimes(&[("iOS", "27.2", "23C55")]),
            MATCHES => matches("23C55"),
            DEVICES => format!(
                r#"{{"devices": {{"{RUNTIME}": [{{"udid": "MINE", "name": "iPhone 17", "deviceTypeIdentifier": "{PHONE}"}}, {{"udid": "OTHER", "name": "builds-1", "deviceTypeIdentifier": "{PAD}"}}, {{"udid": "OURS", "name": "builds-2", "deviceTypeIdentifier": "{PAD}"}}]}}}}"#
            ),
            _ => String::new(),
        })
    };
    assert_eq!(
        ready_as_it_is(&mut run, "builds-2").unwrap(),
        Ok("OURS".to_string())
    );
    assert_eq!(
        asked,
        [
            RUNTIMES.to_string(),
            MATCHES.to_string(),
            DEVICES.to_string(),
            "xcrun simctl bootstatus 'OURS' -b".to_string(),
        ]
    );
}

#[test]
fn a_run_with_no_device_type_creates_the_leased_device_of_the_type_of_another_of_builds() {
    let mut asked = Vec::new();
    let mut run = |script: &str, _: &str| -> Result<String> {
        asked.push(script.to_string());
        Ok(match script {
            RUNTIMES => runtimes(&[("iOS", "27.2", "23C55")]),
            MATCHES => matches("23C55"),
            DEVICES => format!(
                r#"{{"devices": {{"{RUNTIME}": [{{"udid": "OLD", "name": "builds", "deviceTypeIdentifier": "{PHONE}"}}, {{"udid": "ONE", "name": "builds-1", "deviceTypeIdentifier": "{PAD}"}}]}}}}"#
            ),
            script if script.starts_with("xcrun simctl create") => "NEW\n".to_string(),
            _ => String::new(),
        })
    };
    assert_eq!(
        ready_as_it_is(&mut run, "builds-2").unwrap(),
        Ok("NEW".to_string())
    );
    assert_eq!(
        asked[3..],
        [
            format!("xcrun simctl create 'builds-2' '{PAD}' '{RUNTIME}'"),
            "xcrun simctl bootstatus 'NEW' -b".to_string(),
        ]
    );
}

#[test]
fn a_run_with_no_device_type_fails_on_a_host_with_no_device_of_builds() {
    let mut run = |script: &str, _: &str| -> Result<String> {
        Ok(match script {
            RUNTIMES => runtimes(&[("iOS", "27.2", "23C55")]),
            MATCHES => matches("23C55"),
            DEVICES => format!(
                r#"{{"devices": {{"{RUNTIME}": [{{"udid": "MINE", "name": "iPhone 17", "deviceTypeIdentifier": "{PHONE}"}}]}}}}"#
            ),
            other => panic!("builds touched a device: {other}"),
        })
    };
    let error = ready_as_it_is(&mut run, "builds-1")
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
    let mut run = |script: &str, _: &str| -> Result<String> {
        Ok(match script {
            RUNTIMES => runtimes(&[("iOS", "27.2", "23C55")]),
            MATCHES => matches("23C55"),
            other => panic!("builds touched a device: {other}"),
        })
    };
    assert_eq!(
        ready(&mut run, "builds-1", PAD).unwrap(),
        Err(Unusable::NoDeviceType {
            runtime: "iOS 27.2".to_string(),
            device_type: PAD.to_string()
        })
    );
}

#[test]
fn ready_refuses_a_runtime_that_is_not_the_build_the_hosts_xcode_chose() {
    let mut run = |script: &str, _: &str| -> Result<String> {
        Ok(match script {
            RUNTIMES => runtimes(&[("iOS", "27.2", "24B91016s")]),
            MATCHES => matches("24B8117"),
            other => panic!("builds touched a device: {other}"),
        })
    };
    let unusable = ready(&mut run, "builds-1", PHONE).unwrap().unwrap_err();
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
        setup_plan(&images, &devices, "24B8117", 1),
        Setup {
            download: false,
            delete_devices: vec!["D1".to_string()],
            delete_images: vec!["OLD".to_string()],
            retire_devices: vec![],
        }
    );
    assert_eq!(
        setup_plan(&images[..1], &devices, "24B8117", 1),
        Setup {
            download: true,
            delete_devices: vec!["D1".to_string()],
            delete_images: vec!["OLD".to_string()],
            retire_devices: vec![],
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
        setup_plan(&images, &devices, "24B8117", 1),
        Setup {
            download: false,
            delete_devices: vec![],
            delete_images: vec!["FALLBACK".to_string()],
            retire_devices: vec![],
        }
    );
}

#[test]
fn setup_deletes_the_devices_builds_no_longer_keeps_and_leaves_the_persons() {
    let images = [image("NEW", "24B8117", RUNTIME, PHONES)];
    let devices = [
        device("MINE", "iPhone 17", PHONE, RUNTIME),
        device("NAMED", "builds-not", PHONE, RUNTIME),
        device("SINGLE", "builds", PHONE, RUNTIME),
        device("ONE", "builds-1", PHONE, RUNTIME),
        device("TWO", "builds-2", PHONE, RUNTIME),
        device("THREE", "builds-3", PHONE, RUNTIME),
    ];
    assert_eq!(
        setup_plan(&images, &devices, "24B8117", 2).retire_devices,
        ["SINGLE", "THREE"]
    );
}

#[test]
fn a_host_keeps_a_device_for_each_share_of_its_memory_and_cores_and_at_least_one() {
    let gib = 1u64 << 30;
    // The M1: 10 cores, 16 GB.
    assert_eq!(device_count(&format!("10\n{}\n", 16 * gib)).unwrap(), 2);
    // This Mac: 14 cores, 48 GB.
    assert_eq!(device_count(&format!("14\n{}\n", 48 * gib)).unwrap(), 3);
    assert_eq!(device_count(&format!("4\n{}\n", 8 * gib)).unwrap(), 1);
    assert_eq!(device_count(&format!("2\n{}\n", 4 * gib)).unwrap(), 1);
    assert!(device_count("10\n").is_err());
    assert!(device_count("ten 16").is_err());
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
            HARDWARE => format!("10\n{}\n", 16u64 << 30),
            "xcrun simctl runtime match set 'iphoneos27.2' '24B8117'" => {
                *chosen.borrow_mut() = "24B8117".to_string();
                String::new()
            }
            other => panic!("ran {other}"),
        })
    };
    let said = set_up(places, crate::host::LOCAL, at_terminal, &mut run, &mut sudo);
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
        "installed the iOS simulator runtime 24B8117; set 24B8117 as the runtime its Xcode chooses for iphoneos27.2; runs 2 iOS runs at once, each in a simulator device of its own"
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
