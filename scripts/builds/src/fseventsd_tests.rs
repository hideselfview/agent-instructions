use super::*;
use std::cell::RefCell;

fn host(name: &str) -> Host {
    Host {
        name: name.to_string(),
        target: None,
        cores: 10,
    }
}

#[test]
fn reads_the_resident_memory_of_fseventsd() {
    assert_eq!(
        parse_rss_kib("fseventsd_rss_kib=5497000\n"),
        Ok(Some(5_497_000))
    );
    assert_eq!(parse_rss_kib(""), Ok(None));
    assert!(parse_rss_kib("fseventsd_rss_kib=many\n").is_err());
}

#[test]
fn restarts_only_past_the_limit() {
    assert!(!needs_restart(4_544));
    assert!(!needs_restart(LIMIT_KIB));
    assert!(needs_restart(LIMIT_KIB + 1));
    assert!(needs_restart(5_497_000));
}

#[test]
fn a_big_fseventsd_is_restarted_and_a_small_one_is_left() {
    let ran = RefCell::new(Vec::new());
    let sizes = |host: &Host, script: &str| -> std::result::Result<String, String> {
        ran.borrow_mut().push(format!("{} {script}", host.name));
        if script == READ_SCRIPT {
            Ok(match host.name.as_str() {
                "local" => "fseventsd_rss_kib=5497000\n",
                "m1" | "m2" => "fseventsd_rss_kib=4544\n",
                _ => "",
            }
            .to_string())
        } else {
            Ok(String::new())
        }
    };
    let lines = fix_hosts(&[host("local"), host("m1"), host("m2")], &sizes);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with("restarted fseventsd on this Mac"),
        "{lines:?}"
    );
    let restarts: Vec<_> = ran
        .borrow()
        .iter()
        .filter(|run| run.ends_with(RESTART_SCRIPT))
        .cloned()
        .collect();
    assert_eq!(restarts, [format!("local {RESTART_SCRIPT}")]);
}

#[test]
fn a_host_with_no_fseventsd_says_so() {
    let run = |_: &Host, _: &str| -> std::result::Result<String, String> { Ok(String::new()) };
    let lines = fix_hosts(&[host("m1")], &run);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("found no fseventsd process"), "{lines:?}");
}

#[test]
fn a_restart_that_sudo_refuses_says_how_to_allow_it() {
    let run = |_: &Host, script: &str| -> std::result::Result<String, String> {
        if script == READ_SCRIPT {
            Ok("fseventsd_rss_kib=2000000\n".to_string())
        } else {
            Err("sudo: a password is required".to_string())
        }
    };
    let lines = fix_hosts(&[host("m1")], &run);
    assert!(
        lines[0].contains("failed: sudo: a password is required"),
        "{lines:?}"
    );
    assert!(lines[0].contains("builds host setup m1"), "{lines:?}");
}

#[test]
fn the_sudoers_rule_allows_exactly_the_restart() {
    assert_eq!(
        rule("dima"),
        "dima ALL=(root) NOPASSWD: /usr/bin/killall fseventsd"
    );
    let commands = install_commands("dima");
    assert!(commands[0].contains("'dima ALL=(root) NOPASSWD: /usr/bin/killall fseventsd'"));
    assert!(commands[0].contains("/etc/sudoers.d/fseventsd.new"));
    assert!(commands[2].starts_with("sudo visudo -cf "));
    assert!(commands[3].ends_with("/etc/sudoers.d/fseventsd"));
    assert!(host::plain_user_name("dima") && host::plain_user_name("a.b-c_1"));
    assert!(
        !host::plain_user_name("")
            && !host::plain_user_name("a b")
            && !host::plain_user_name("a\nALL=(ALL) ALL")
    );
}

#[test]
fn only_a_rule_with_no_password_allows_the_restart() {
    let with = "User dima may run the following commands on Mac:\n    (ALL) ALL\n    (root) NOPASSWD: /usr/bin/killall fseventsd\n";
    assert!(allows_restart(with));
    let list = "    (root) NOPASSWD: /usr/bin/powermetrics, /usr/bin/killall fseventsd, /usr/sbin/dtrace\n";
    assert!(allows_restart(list));
    let without = "    (ALL) ALL\n    (root) NOPASSWD: /usr/bin/powermetrics\n";
    assert!(!allows_restart(without));
    assert!(!allows_restart("    (root) /usr/bin/killall fseventsd\n"));
    assert!(!allows_restart("sudo: a password is required\n"));
}
