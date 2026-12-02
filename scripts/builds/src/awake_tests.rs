use super::*;

/// A record file for one test, gone when the value is.
struct Record(PathBuf);

impl Record {
    fn new(name: &str) -> Record {
        let path = std::env::temp_dir().join(format!(
            "builds-test-awake-{name}-{}",
            crate::job_claim::now_nanos()
        ));
        Record(path)
    }

    fn power(&self) -> Power {
        Power::Record(self.0.clone())
    }

    fn lines(&self) -> Vec<String> {
        match std::fs::read_to_string(&self.0) {
            Ok(text) => text.lines().map(str::to_string).collect(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => panic!("reading {}: {error}", self.0.display()),
        }
    }
}

impl Drop for Record {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn host(target: Option<&str>) -> Host {
    Host {
        name: "m1".to_string(),
        target: target.map(str::to_string),
        cores: 10,
        speed: None,
        band: None,
    }
}

/// The lines for one assertion of <kind> named <name> that this process took
/// and released.
fn took_and_released(kind: &str, name: &str) -> [String; 2] {
    let line = format!("{kind} {} {name}", std::process::id());
    [format!("take {line}"), format!("release {line}")]
}

#[test]
fn work_keeps_this_mac_from_idle_sleep_and_from_a_closed_lids_sleep_until_it_ends() {
    let record = Record::new("work");
    let awake = KeepAwake::while_working(&record.power(), "land side-1\nnow").unwrap();
    let [take_idle, release_idle] =
        took_and_released("PreventUserIdleSystemSleep", "builds: land side-1 now");
    let [take_system, release_system] =
        took_and_released("PreventSystemSleep", "builds: land side-1 now");
    assert_eq!(
        record.lines(),
        [take_idle.clone(), take_system.clone()],
        "a Mac on power with its lid closed or in a maintenance wake sleeps unless PreventSystemSleep is held"
    );
    drop(awake);
    assert_eq!(
        record.lines(),
        [take_idle, take_system, release_idle, release_system]
    );
}

#[test]
fn a_connection_to_a_host_keeps_this_mac_answering_until_it_ends() {
    let record = Record::new("host");
    let awake = KeepAwake::for_host(&record.power(), &host(Some("u@m1")), "a job of demo").unwrap();
    drop(awake);
    assert_eq!(
        record.lines(),
        took_and_released("NetworkClientActive", "builds: a job of demo on host m1")
    );
}

#[test]
fn work_on_this_mac_opens_no_connection_to_keep_answering() {
    let record = Record::new("local");
    drop(KeepAwake::for_host(&record.power(), &host(None), "a job of demo").unwrap());
    assert_eq!(record.lines(), Vec::<String>::new());
}

#[test]
fn a_hold_until_the_input_ends_takes_both_assertions_says_so_and_releases_at_the_end() {
    let record = Record::new("until-input");
    let mut input = std::io::Cursor::new(Vec::<u8>::new());
    let mut out = Vec::new();
    hold_until_input_ends(&record.power(), "a build", None, &mut input, &mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), format!("{HELD}\n"));
    let [take_idle, release_idle] =
        took_and_released("PreventUserIdleSystemSleep", "builds: a build");
    let [take_system, release_system] = took_and_released("PreventSystemSleep", "builds: a build");
    assert_eq!(
        record.lines(),
        [take_idle, take_system, release_idle, release_system]
    );
}

/// A host that answers over a stand-in ssh (host_tests.rs `fake_ssh`), whose
/// `builds` runs the lines <body>.
fn host_running(name: &str, body: &str) -> (crate::testing::Scratch, crate::host::Ssh, Host) {
    use std::os::unix::fs::PermissionsExt;
    let scratch = crate::testing::Scratch::new(name);
    let home = scratch.dir.join("host-home");
    let ssh = crate::host::tests::fake_ssh(&scratch, &home);
    let bin = crate::links::bin(&home);
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("builds"), format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(bin.join("builds"), std::fs::Permissions::from_mode(0o755)).unwrap();
    (scratch, ssh, host(Some("u@m1")))
}

#[test]
fn a_host_is_held_awake_by_one_connection_that_lasts_until_it_is_dropped() {
    let (scratch, ssh, host) = host_running(
        "host-hold",
        r#"echo "$*" >> "$HOME/args"
echo held
cat >/dev/null"#,
    );
    let hold = HostHold::start(&ssh, &host, "the ios build of demo in m1:app-1", None).unwrap();
    let args = std::fs::read_to_string(scratch.dir.join("host-home/args")).unwrap();
    assert_eq!(
        args.trim(),
        format!("{HOLD_COMMAND} {UNTIL_INPUT_ENDS} the ios build of demo in m1:app-1")
    );
    drop(hold);
}

#[test]
fn a_host_that_cannot_hold_awake_fails_the_build_naming_what_it_said() {
    let (_scratch, ssh, host) =
        host_running("host-hold-fails", "echo 'no assertions here' >&2\nexit 7");
    let Err(error) = HostHold::start(&ssh, &host, "a build", None) else {
        panic!("a host that holds nothing must fail");
    };
    let said = error.text();
    assert!(
        said.contains("host m1") && said.contains("no assertions here"),
        "{said}"
    );
}

#[test]
fn a_connection_that_holds_a_checkout_names_its_folder_to_the_host() {
    let (scratch, ssh, host) = host_running(
        "host-hold-guard",
        r#"echo "$*" >> "$HOME/args"
echo held
cat >/dev/null"#,
    );
    let hold = HostHold::start(
        &ssh,
        &host,
        "the ios build of demo in m1:app-1",
        Some("/home/dev/demo-worktrees/app-1"),
    )
    .unwrap();
    let args = std::fs::read_to_string(scratch.dir.join("host-home/args")).unwrap();
    assert_eq!(
        args.trim(),
        format!(
            "{HOLD_COMMAND} {UNTIL_INPUT_ENDS} the ios build of demo in m1:app-1 /home/dev/demo-worktrees/app-1"
        )
    );
    drop(hold);
}
