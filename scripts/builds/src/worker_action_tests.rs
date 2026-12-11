use super::macos::{act, developer_dir};
use super::*;
use crate::simulator::tests::{linked_device, matches, runtimes};
use crate::testing::{Scratch, executable};

const PHONE: &str = "com.apple.CoreSimulator.SimDeviceType.iPhone-17";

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
        crate::simulator_lock::LeaseFor::Look,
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
        log.contains(" worker=local tool=command what= cpu_count=2 wall_s="),
        "{log}"
    );
    assert!(log.ends_with(" status=3\n"), "{log}");
    assert!(log.contains(" peak_in_use_mb="), "{log}");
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
    )
    .unwrap_err()
    .text();
    assert!(
        error.contains("BUILDS_SIMULATOR_TYPE is not UTF-8"),
        "{error}"
    );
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

/// Why a Mac worker's action fails when its environment lacks <name>.
fn failure_without(name: &str, scratch: &Scratch) -> String {
    let mut environment = worker_environment(scratch);
    environment.remove(OsStr::new(name));
    act(
        &scratch.places(),
        &scratch.system(),
        environment,
        &command(scratch, 0),
    )
    .unwrap_err()
    .text()
}

#[test]
fn a_mac_action_needs_the_xcodes() {
    let scratch = Scratch::new("worker-action-no-xcodes");
    let error = failure_without("NL_XCODES", &scratch);
    assert!(error.contains("NL_XCODES is not set"), "{error}");
}

#[test]
fn a_mac_action_needs_the_device_count() {
    let scratch = Scratch::new("worker-action-no-devices");
    let error = failure_without("NL_SIMULATORS", &scratch);
    assert!(error.contains("NL_SIMULATORS is not set"), "{error}");
}

/// What a Linux worker gives an action, with the memory pressure file beside
/// it reading <avg10>.
fn linux_worker(scratch: &Scratch, avg10: &str) -> (Environment, std::path::PathBuf) {
    let mut environment = worker_environment(scratch);
    for name in ["NL_XCODES", "NL_SIMULATORS", "NL_BUILD_ROOT"] {
        environment.remove(OsStr::new(name));
    }
    environment.insert("NL_WORKER".into(), "cloud-1".into());
    let pressure = scratch.dir.join("pressure");
    std::fs::write(&pressure, pressure_text(avg10)).unwrap();
    (environment, pressure)
}

/// /proc/pressure/memory as the kernel writes it, `some` stalled <avg10>.
fn pressure_text(avg10: &str) -> String {
    format!(
        "some avg10={avg10} avg60=1.00 avg300=0.50 total=1234\nfull avg10=40.00 avg60=0.00 avg300=0.00 total=0\n"
    )
}

#[test]
fn a_linux_action_runs_with_its_cores_and_no_mac_variables() {
    let scratch = Scratch::new("worker-action-linux");
    let (environment, pressure) = linux_worker(&scratch, "0.00");
    let status = linux::act(environment, &command(&scratch, 3), &pressure).unwrap();
    assert_eq!(status, 3);
    let out = said(&scratch, "out");
    assert!(out.contains("RUST_TEST_THREADS=2"), "{out}");
    assert!(!out.contains("DEVELOPER_DIR="), "{out}");
    let log = said(&scratch, "logs/actions.log");
    assert!(
        log.contains(" worker=cloud-1 tool=command what= cpu_count=2 wall_s="),
        "{log}"
    );
}

#[test]
fn a_linux_action_that_asks_for_a_simulator_fails_naming_it() {
    let scratch = Scratch::new("worker-action-linux-simulator");
    let (mut environment, pressure) = linux_worker(&scratch, "0.00");
    environment.insert(SIMULATOR_TYPE.into(), PHONE.into());
    let error = linux::act(environment, &command(&scratch, 0), &pressure)
        .unwrap_err()
        .text();
    assert!(error.contains("command"), "{error}");
    assert!(error.contains(PHONE), "{error}");
    assert!(!scratch.dir.join("out.calls").exists());
}

#[test]
fn a_linux_action_fails_when_memory_pressure_cannot_be_read() {
    let scratch = Scratch::new("worker-action-linux-unread");
    let (environment, pressure) = linux_worker(&scratch, "0.00");
    std::fs::remove_file(&pressure).unwrap();
    let error = linux::act(environment, &command(&scratch, 0), &pressure)
        .unwrap_err()
        .text();
    assert!(error.contains("pressure"), "{error}");
    assert!(!scratch.dir.join("out.calls").exists());
}

#[test]
fn memory_is_short_above_ten_percent_of_stalls() {
    let short = |text: &str| linux::short_of_memory(text).map_err(|error| error.text());
    assert!(!short(&pressure_text("0.00")).unwrap());
    assert!(!short(&pressure_text("10.00")).unwrap());
    assert!(short(&pressure_text("10.01")).unwrap());
    assert!(short("full avg10=0.00\n").is_err());
}

/// A Linux worker reads each process's parent, group and start time from
/// /proc/<pid>/stat, past a name that holds spaces and parentheses.
#[test]
fn a_linux_process_is_read_from_its_stat_line() {
    let stat = "7 (a ) b) S 3 5 5 0 -1 4194560 1 0 0 0 0 0 0 0 20 0 1 0 8123 100 2\n";
    let process = linux::process_of(7, stat).unwrap();
    assert_eq!((process.ppid, process.group, process.started), (3, 5, 8123));
}

/// Bazel's test-setup.sh starts the test with `set -m`, in a process group of
/// its own. The memory the peak is read from counts that process's too.
#[test]
fn an_actions_memory_counts_a_child_in_a_process_group_of_its_own() {
    // perl says when it holds its 200 MB, and holds it until its input ends.
    let child = "set -m\n/usr/bin/perl -e '$| = 1; my $x = \"a\" x (200 << 20); print \"holds\\n\"; <STDIN>' &\nwait $!";
    let mut action = std::process::Command::new("/bin/sh")
        .args(["-c", child])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = String::new();
    let out = action.stdout.take().unwrap();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(out), &mut said).unwrap();
    assert_eq!(said, "holds\n");
    let memory = action_memory(&mut HashSet::new()).unwrap();
    drop(action.stdin.take());
    assert!(action.wait().unwrap().success());
    assert!(memory >= 200 << 20, "{memory}");
}
