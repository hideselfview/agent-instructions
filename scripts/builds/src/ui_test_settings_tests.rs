use super::*;
use crate::host::tests::fake_ssh;
use crate::testing::Scratch;

/// What `SCRIPT` prints on a Mac with every setting on, as m1 printed it.
const ALL_ON: &str = "ui_user=dmitry
ui_automation=Automation Mode is disabled. This device DOES NOT REQUIRE user authentication to enable Automation Mode.
ui_developer_mode=Developer mode is currently enabled.
ui_developer_group=yes dmitry is a member of _developer
";

/// `ALL_ON` with the line of <key> saying <said>.
fn with(key: &str, said: &str) -> String {
    ALL_ON
        .lines()
        .map(|line| match line.split_once('=') {
            Some((at, _)) if at == key => format!("{key}={said}\n"),
            _ => format!("{line}\n"),
        })
        .collect()
}

fn settings(missing: &[Setting]) -> UiTestSettings {
    UiTestSettings {
        user: "dmitry".to_string(),
        missing: missing.to_vec(),
    }
}

fn host(name: &str) -> Host {
    Host {
        name: name.to_string(),
        target: Some(format!("u@{name}")),
        cores: 10,
    }
}

/// A setting is on only when its tool says so; any other answer, a tool that
/// is not there included, counts as off.
#[test]
fn reads_which_settings_a_host_lacks() {
    assert_eq!(parse(ALL_ON).unwrap(), settings(&[]));
    let lacks = |key: &str, said: &str| parse(&with(key, said)).unwrap().missing;
    assert_eq!(
        lacks(
            "ui_automation",
            "Automation Mode is disabled. This device REQUIRES user authentication to enable Automation Mode."
        ),
        [Setting::AutomationMode]
    );
    assert_eq!(
        lacks(
            "ui_automation",
            "sh: /usr/bin/automationmodetool: No such file or directory"
        ),
        [Setting::AutomationMode]
    );
    assert_eq!(
        lacks("ui_developer_mode", "Developer mode is currently disabled."),
        [Setting::DeveloperMode]
    );
    assert_eq!(
        lacks(
            "ui_developer_mode",
            "Developer mode rights are in an unknown state."
        ),
        [Setting::DeveloperMode]
    );
    assert_eq!(
        lacks(
            "ui_developer_group",
            "no dmitry is NOT a member of _developer"
        ),
        [Setting::DeveloperGroup]
    );
    assert!(parse(&with("ui_user", "")).is_err());
    assert!(
        parse(&with("ui_user", "a b")).is_err(),
        "the user goes into a command"
    );
    assert!(parse("ui_user=dmitry\n").is_err());
}

#[test]
fn each_setting_names_the_command_that_turns_it_on() {
    let missing = settings(&Setting::ALL);
    assert_eq!(
        missing.commands(),
        [
            "sudo automationmodetool enable-automationmode-without-authentication",
            "sudo DevToolsSecurity -enable",
            "sudo dseditgroup -o edit -a dmitry -t user _developer",
        ]
    );
}

/// `read` runs the real checks, which only read, through the host's shell
/// (here a fake ssh that runs them on this Mac) and parses what they print.
#[test]
fn reads_a_hosts_settings_over_ssh() {
    let scratch = Scratch::new("ui-settings-read");
    let places = scratch.places();
    let ssh = fake_ssh(&scratch, &scratch.dir.join("remote-home"));
    let found = read(&places, &ssh, &host("m1")).unwrap();
    let me = String::from_utf8(
        std::process::Command::new("id")
            .arg("-un")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(found.user, me.trim());
    let gone = Host {
        target: Some("unreachable".to_string()),
        ..host("gone")
    };
    assert!(read(&places, &ssh, &gone).is_err());
}
