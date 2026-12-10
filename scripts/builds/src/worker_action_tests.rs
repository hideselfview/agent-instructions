use super::*;
use crate::simulator::tests::{linked_device, matches, runtimes};
use crate::testing::{Scratch, executable};

const PHONE: &str = "com.apple.CoreSimulator.SimDeviceType.iPhone-17";

fn normal() -> Result<Pressure> {
    Ok(Pressure::Normal)
}

/// What a worker gives an action of two cores, with the folders in <scratch>.
fn worker_environment(scratch: &Scratch) -> Environment {
    let folder = scratch.dir.join("action");
    let logs = scratch.dir.join("logs");
    for dir in [&folder, &logs] {
        std::fs::create_dir_all(dir).unwrap();
    }
    [
        ("PATH", "/bin:/usr/bin".to_string()),
        ("NL_WORKER", "local".to_string()),
        (
            "NL_XCODES",
            "27B52 27.2 /Applications/Xcode.app/Contents/Developer".to_string(),
        ),
        ("NL_CPU_COUNT", "2".to_string()),
        ("NL_ACTION_DIR", folder.display().to_string()),
        ("NL_LOGS", logs.display().to_string()),
        ("NL_SIMULATORS", "1".to_string()),
        ("NL_BUILDS", "/h/.local/bin/builds".to_string()),
        ("NL_BUILD_ROOT", scratch.places().root.display().to_string()),
        ("OUT", scratch.dir.join("out").display().to_string()),
    ]
    .into_iter()
    .map(|(name, value)| (name.into(), value.into()))
    .collect()
}

/// A command that writes `ran` to the log of calls and its environment to
/// `out`, and exits with <status>.
fn command(scratch: &Scratch, status: u8) -> Vec<OsString> {
    command_that(scratch, &format!("exit {status}"))
}

/// A command that does as `command`'s, and then runs <end>.
fn command_that(scratch: &Scratch, end: &str) -> Vec<OsString> {
    let path = scratch.dir.join("command");
    executable(
        &path,
        format!(
            "#!/bin/sh\n/usr/bin/env >\"$OUT\"\necho \"ran $BUILDS_SIMULATOR\" >>\"$OUT.calls\"\n{end}\n"
        ),
    );
    vec![path.into()]
}

/// A stand-in system whose `xcrun` answers simctl for a host with one booted
/// device, `builds-1` (`UDID1`), that runs one app of a test, and logs each
/// app it ends or uninstalls to the log of calls. It fails to uninstall when
/// the file `fails` exists.
fn simulator_system(scratch: &Scratch) -> crate::system::System {
    let write = |name: &str, text: &str| std::fs::write(scratch.dir.join(name), text).unwrap();
    write("runtimes", &runtimes(&[("iOS", "27.2", "24B8117")]));
    write("matches", &matches("24B8117"));
    write(
        "devices",
        &format!(
            r#"{{"devices": {{"com.apple.CoreSimulator.SimRuntime.iOS-27-2": [{{"udid": "UDID1", "name": "builds-1", "deviceTypeIdentifier": "{PHONE}", "state": "Booted"}}]}}}}"#
        ),
    );
    write(
        "apps",
        "{\n    \"fm.test.App\" =     {\n        ApplicationType = User;\n    };\n}\n",
    );
    linked_device(scratch, "UDID1");
    let dir = scratch.dir.display();
    scratch.stand_in(
        "xcrun",
        &format!(
            r#"case "$2 $3" in
"list runtimes") cat '{dir}/runtimes' ;;
"runtime match") cat '{dir}/matches' ;;
"list devices") cat '{dir}/devices' ;;
"spawn "*) printf '311\t0\tUIKitApplication:fm.test.App[0x1]\n' ;;
"listapps "*) cat '{dir}/apps' ;;
"terminate "*) echo "terminate $4 $DEVELOPER_DIR" >>'{dir}/out.calls' ;;
"uninstall "*) echo "uninstall $4" >>'{dir}/out.calls'; [ ! -e '{dir}/fails' ] ;;
*) exit 1 ;;
esac"#
        ),
    );
    scratch.system()
}

fn said(scratch: &Scratch, name: &str) -> String {
    std::fs::read_to_string(scratch.dir.join(name)).unwrap()
}

/// Whether no run leases `builds-1`.
fn device_is_free(scratch: &Scratch) -> bool {
    crate::simulator_lock::try_take(
        &scratch.places(),
        crate::host::LOCAL,
        "builds-1",
        "a test",
        LeaseFor::Look,
    )
    .unwrap()
    .is_ok()
}

/// An action that asks for no simulator runs with its Xcode and its cores,
/// with none of the worker's own variables and no device, and returns the
/// command's status; the log of actions gets a line.
#[test]
fn an_action_that_asks_for_no_simulator_runs_with_its_xcode_and_cores() {
    let scratch = Scratch::new("worker-action-plain");
    let status = act(
        &scratch.places(),
        &scratch.system(),
        worker_environment(&scratch),
        &command(&scratch, 3),
        &normal,
    )
    .unwrap();
    assert_eq!(status, 3);
    let out = said(&scratch, "out");
    let has = |line: &str| out.lines().any(|found| found == line);
    assert!(has(
        "DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer"
    ));
    assert!(has("RUST_TEST_THREADS=2"));
    assert!(out.contains("MAKEFLAGS=-j2 --jobserver-auth=fifo:"));
    assert!(has("NL_WORKER=local"));
    for name in OWN_VARIABLES {
        assert!(!out.contains(&format!("{name}=")), "{out}");
    }
    assert!(!out.contains("BUILDS_SIMULATOR"), "{out}");
    assert_eq!(said(&scratch, "out.calls"), "ran \n");
    assert!(!scratch.dir.join("action/jobserver").exists());
    let log = said(&scratch, "logs/actions.log");
    assert!(
        log.contains(" tool=command what= cpu_count=2 pressure=1 waited_s=0 wall_s="),
        "{log}"
    );
    assert!(log.ends_with(" status=3\n"), "{log}");
}

/// An action that asks for a simulator runs with the id of a booted device,
/// whose apps end and are uninstalled before and after the command, and the
/// lease frees.
#[test]
fn a_simulator_action_runs_in_a_leased_device_that_is_cleaned_up_after() {
    let scratch = Scratch::new("worker-action-simulator");
    let system = simulator_system(&scratch);
    let mut environment = worker_environment(&scratch);
    environment.insert(SIMULATOR_TYPE.into(), PHONE.into());
    let status = act(
        &scratch.places(),
        &system,
        environment,
        &command(&scratch, 0),
        &normal,
    )
    .unwrap();
    assert_eq!(status, 0);
    assert_eq!(
        said(&scratch, "out.calls"),
        "terminate fm.test.App /Applications/Xcode.app/Contents/Developer\nuninstall fm.test.App\nran UDID1\nterminate fm.test.App /Applications/Xcode.app/Contents/Developer\nuninstall fm.test.App\n"
    );
    assert!(device_is_free(&scratch));
}

/// A command that fails keeps its status, and its device is cleaned up.
#[test]
fn a_failed_simulator_action_cleans_up_its_device() {
    let scratch = Scratch::new("worker-action-failed");
    let system = simulator_system(&scratch);
    let mut environment = worker_environment(&scratch);
    environment.insert(SIMULATOR_TYPE.into(), PHONE.into());
    let status = act(
        &scratch.places(),
        &system,
        environment,
        &command(&scratch, 4),
        &normal,
    )
    .unwrap();
    assert_eq!(status, 4);
    assert!(said(&scratch, "out.calls").ends_with("uninstall fm.test.App\n"));
}

/// A cleanup that fails after the command fails an action whose command
/// passed, and the lease frees.
#[test]
fn a_failed_cleanup_fails_the_action() {
    let scratch = Scratch::new("worker-action-cleanup");
    let system = simulator_system(&scratch);
    let fails = format!("touch '{}'", scratch.dir.join("fails").display());
    let mut environment = worker_environment(&scratch);
    environment.insert(SIMULATOR_TYPE.into(), PHONE.into());
    let status = act(
        &scratch.places(),
        &system,
        environment,
        &command_that(&scratch, &fails),
        &normal,
    )
    .unwrap();
    assert_eq!(status, 1);
    assert!(device_is_free(&scratch));
    assert!(said(&scratch, "logs/actions.log").ends_with(" status=1\n"));
}

/// A device that cannot be cleaned up runs no command, and the lease frees.
#[test]
fn a_device_that_cannot_be_cleaned_up_runs_no_command() {
    let scratch = Scratch::new("worker-action-dirty");
    let system = simulator_system(&scratch);
    std::fs::write(scratch.dir.join("fails"), "").unwrap();
    let mut environment = worker_environment(&scratch);
    environment.insert(SIMULATOR_TYPE.into(), PHONE.into());
    let error = act(
        &scratch.places(),
        &system,
        environment,
        &command(&scratch, 0),
        &normal,
    )
    .unwrap_err()
    .text();
    assert!(error.contains("builds-1 (UDID1)"), "{error}");
    assert!(!said(&scratch, "out.calls").contains("ran"));
    assert!(device_is_free(&scratch));
}

/// A variable that is set and is not UTF-8 fails the action, naming it.
#[test]
fn a_variable_that_is_not_utf_8_fails_the_action() {
    use std::os::unix::ffi::OsStringExt;
    let scratch = Scratch::new("worker-action-utf8");
    let mut environment = worker_environment(&scratch);
    environment.insert(SIMULATOR_TYPE.into(), OsString::from_vec(vec![0xff]));
    let error = act(
        &scratch.places(),
        &scratch.system(),
        environment,
        &command(&scratch, 0),
        &normal,
    )
    .unwrap_err()
    .text();
    assert!(
        error.contains("BUILDS_SIMULATOR_TYPE is not UTF-8"),
        "{error}"
    );
}

/// A device that another run leases is waited for.
#[test]
fn a_lease_waits_for_a_device_that_another_run_leases() {
    let scratch = Scratch::new("worker-action-wait");
    let places = scratch.places();
    let held = crate::simulator_lock::try_take(
        &places,
        crate::host::LOCAL,
        "builds-1",
        "a simulator run",
        LeaseFor::Look,
    )
    .unwrap()
    .ok()
    .unwrap();
    std::thread::scope(|scope| {
        let waits = scope.spawn(|| lease(&places, 1).unwrap().device());
        drop(held);
        assert_eq!(waits.join().unwrap(), "builds-1");
    });
}

#[test]
fn a_worker_with_no_device_refuses_a_simulator_action() {
    let scratch = Scratch::new("worker-action-none");
    let error = lease(&scratch.places(), 0).err().unwrap().text();
    assert!(error.contains("keeps no simulator devices"), "{error}");
}

/// The wait for memory lasts until the pressure reads normal, and logs it.
#[test]
fn an_action_waits_while_memory_pressure_is_above_normal() {
    let scratch = Scratch::new("worker-action-pressure");
    let reads = std::cell::Cell::new(0);
    let pressure = || {
        reads.set(reads.get() + 1);
        Ok(if reads.get() < 3 {
            Pressure::Warning
        } else {
            Pressure::Normal
        })
    };
    let (level, _) =
        wait_for_memory(&pressure, Duration::ZERO, &scratch.dir, "tool=x what=y").unwrap();
    assert_eq!((level, reads.get()), (Pressure::Warning, 3));
    let log = said(&scratch, "pressure.log");
    assert!(log.contains(" waiting: memory pressure 2, tool=x what=y\n"));
    assert!(log.contains(" waited 0s: tool=x what=y\n"));
}

#[test]
fn the_xcode_of_an_action_is_the_one_its_version_names() {
    let xcodes = "27B52 27.2 /A/Developer\n26C1 26.0.1 /B Xcode/Developer";
    let dir = |wanted| developer_dir(xcodes, wanted).map_err(|error| error.text());
    assert_eq!(dir(None).unwrap(), "/A/Developer");
    assert_eq!(dir(Some("26.0.1.26C1")).unwrap(), "/B Xcode/Developer");
    assert_eq!(dir(Some("27.2.0")).unwrap(), "/A/Developer");
    assert!(dir(Some("27.2.0.99Z9")).unwrap_err().contains("99Z9"));
    assert!(dir(Some("25.0")).is_err());
    let error = developer_dir("27B52 27.2 \n26C1 26.0.1 /B/Developer", None)
        .unwrap_err()
        .text();
    assert!(error.contains("\"27B52 27.2 \""), "{error}");
}

#[test]
fn the_log_names_a_wrapped_tool_and_what_it_makes() {
    let words = |line: &str| line.split(' ').map(OsString::from).collect::<Vec<_>>();
    assert_eq!(
        describe(&words(
            "/x/process_wrapper --env-file e -- /y/rustc --edition @bazel-out/darwin/bin/crates/a-0.params"
        )),
        ("rustc".to_string(), "crates/a-0.params".to_string())
    );
    assert_eq!(
        describe(&words("external/clang -c bazel-out/darwin/bin/a.o")),
        ("clang".to_string(), "a.o".to_string())
    );
    assert_eq!(
        describe(&words("/bin/bash script")),
        ("bash".to_string(), "script".to_string())
    );
}
