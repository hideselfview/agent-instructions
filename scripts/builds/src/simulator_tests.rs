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
fn builds_uses_its_device_when_it_fits() {
    let devices = [
        device("MINE", "iPhone 17", PHONE, RUNTIME),
        device("A1", "builds", PHONE, RUNTIME),
    ];
    assert_eq!(
        plan(&devices, RUNTIME, PHONE),
        Plan {
            delete: vec![],
            device: UseOrCreate::Use("A1".to_string())
        }
    );
}

#[test]
fn builds_creates_its_device_when_the_host_has_none() {
    let devices = [device("MINE", "iPhone 17", PHONE, RUNTIME)];
    assert_eq!(
        plan(&devices, RUNTIME, PHONE),
        Plan {
            delete: vec![],
            device: UseOrCreate::Create
        }
    );
}

#[test]
fn builds_replaces_its_device_when_its_type_or_runtime_differs() {
    let other_runtime = "com.apple.CoreSimulator.SimRuntime.iOS-18-5";
    for wrong in [
        device("A1", "builds", PAD, RUNTIME),
        device("A1", "builds", PHONE, other_runtime),
    ] {
        let devices = [device("MINE", "builds-not", PAD, other_runtime), wrong];
        assert_eq!(
            plan(&devices, RUNTIME, PHONE),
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
            DEVICES => format!(
                r#"{{"devices": {{"{RUNTIME}": [{{"udid": "OLD", "name": "builds", "deviceTypeIdentifier": "{PAD}"}}]}}}}"#
            ),
            script if script.starts_with("xcrun simctl create") => "NEW\n".to_string(),
            _ => String::new(),
        })
    };
    assert_eq!(ready(&mut run, PHONE).unwrap(), Ok("NEW".to_string()));
    assert_eq!(
        asked,
        [
            RUNTIMES.to_string(),
            DEVICES.to_string(),
            "xcrun simctl delete 'OLD'".to_string(),
            format!("xcrun simctl create builds '{PHONE}' '{RUNTIME}'"),
            "xcrun simctl bootstatus 'NEW' -b".to_string(),
        ]
    );
}

#[test]
fn ready_names_a_runtime_that_runs_no_device_of_the_type() {
    let mut run = |script: &str, _: &str| -> Result<String> {
        assert_eq!(script, RUNTIMES, "builds touched a device");
        Ok(runtimes(&[("iOS", "27.2", "23C55")]))
    };
    assert_eq!(
        ready(&mut run, PAD).unwrap(),
        Err(Unusable::NoDeviceType {
            runtime: "iOS 27.2".to_string(),
            device_type: PAD.to_string()
        })
    );
}

fn image(id: &str, version: &str, runtime: &str, platform: &str) -> Image {
    Image {
        identifier: id.to_string(),
        version: version.to_string(),
        runtime: runtime.to_string(),
        platform: platform.to_string(),
    }
}

const OLD_RUNTIME: &str = "com.apple.CoreSimulator.SimRuntime.iOS-18-5";
const PHONES: &str = "com.apple.platform.iphonesimulator";

#[test]
fn setup_keeps_the_runtime_of_the_hosts_xcode_and_deletes_the_others_with_their_devices() {
    let images = [
        image("OLD", "18.5", OLD_RUNTIME, PHONES),
        image("NEW", "27.2", RUNTIME, PHONES),
        image(
            "WATCH",
            "26.0",
            "watch",
            "com.apple.platform.watchsimulator",
        ),
    ];
    let devices = [
        device("D1", "iPhone 16", PHONE, OLD_RUNTIME),
        device("D2", "builds", PHONE, RUNTIME),
    ];
    assert_eq!(
        setup_plan(&images, &devices, "27.2"),
        Setup {
            download: false,
            delete_devices: vec!["D1".to_string()],
            delete_images: vec!["OLD".to_string()],
        }
    );
    assert_eq!(
        setup_plan(&images[..1], &devices, "27.2"),
        Setup {
            download: true,
            delete_devices: vec!["D1".to_string()],
            delete_images: vec!["OLD".to_string()],
        }
    );
}

#[test]
fn setup_installs_the_runtime_through_sudo_and_clears_the_hosts_record() {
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
    let mut installed = false;
    let mut sudo = |script: &str| -> Result<()> {
        assert_eq!(script, DOWNLOAD);
        installed = true;
        Ok(())
    };
    let said = {
        let mut run = |script: &str, _: &str| -> Result<String> {
            Ok(match script {
                SDK_VERSION => "27.2\n".to_string(),
                IMAGES => "{}".to_string(),
                DEVICES => r#"{"devices": {}}"#.to_string(),
                RUNTIMES => runtimes(&[("iOS", "27.2", "23C55")]),
                other => panic!("ran {other}"),
            })
        };
        set_up(&places, crate::host::LOCAL, true, &mut run, &mut sudo).unwrap()
    };
    assert!(installed);
    assert_eq!(said, "installed the iOS 27.2 simulator runtime");
    assert!(crate::host::refusals(&places).unwrap().is_empty());
}

#[test]
fn setup_with_no_one_at_the_terminal_names_the_command_to_run() {
    let scratch = crate::testing::Scratch::new("simulator-setup-away");
    let places = scratch.places();
    let mut run = |script: &str, _: &str| -> Result<String> {
        Ok(match script {
            SDK_VERSION => "27.2\n".to_string(),
            IMAGES => "{}".to_string(),
            _ => r#"{"devices": {}}"#.to_string(),
        })
    };
    let error = set_up(&places, "m1", false, &mut run, &mut |_| panic!("ran sudo"))
        .unwrap_err()
        .text();
    assert!(error.contains(DOWNLOAD), "{error}");
}
