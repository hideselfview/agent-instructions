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
fn a_hold_until_the_input_ends_takes_both_assertions_says_so_and_releases_at_the_end() {
    let record = Record::new("until-input");
    let mut input = std::io::Cursor::new(Vec::<u8>::new());
    let mut out = Vec::new();
    hold_until_input_ends(&record.power(), "a build", &mut input, &mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), format!("{HELD}\n"));
    let [take_idle, release_idle] =
        took_and_released("PreventUserIdleSystemSleep", "builds: a build");
    let [take_system, release_system] = took_and_released("PreventSystemSleep", "builds: a build");
    assert_eq!(
        record.lines(),
        [take_idle, take_system, release_idle, release_system]
    );
}
