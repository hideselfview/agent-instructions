use super::*;

/// The look reads the host's memory pressure as the probe does, and each
/// daemon of builds by its pid.
#[test]
fn the_look_reads_the_pressure_and_the_daemons_of_builds() {
    let mac = "os=Darwin\nmemory_free_percent=12\nmemory_bytes=34359738368\nmemory_pressure_level=2\nswap_used_mib=0.00\ndaemon=4101\ndaemon=4102\n";
    assert_eq!(
        read_look(mac).unwrap(),
        (Pressure::Warning, vec![4101, 4102])
    );
    let idle = "os=Darwin\nmemory_free_percent=60\nmemory_bytes=34359738368\nmemory_pressure_level=1\nswap_used_mib=0.00\n";
    assert_eq!(read_look(idle).unwrap(), (Pressure::Normal, Vec::new()));
    assert!(read_look("memory_pressure_level=1\n").is_err(), "no OS");
    assert!(
        read_look(&format!("{idle}daemon=x\n")).is_err(),
        "a daemon with no pid"
    );
}

/// Only a daemon whose environment carries a reservation id is builds':
/// the person's own daemons carry none.
#[test]
fn the_scripts_match_only_the_daemons_that_a_job_of_builds_started() {
    let listing = format!(
        "101 java -cp x org.gradle.launcher.daemon.bootstrap.GradleDaemon 8.10 {}=7.1\n102 java -cp x org.gradle.launcher.daemon.bootstrap.GradleDaemon 8.10 HOME=/Users/a\n103 java KotlinCompileDaemon {}=7.2\n104 java GradleWrapperMain {}=7.3\n",
        crate::reservations::ID_VARIABLE,
        crate::reservations::ID_VARIABLE,
        crate::reservations::ID_VARIABLE
    );
    let script = daemons_script("print $1").replace(
        "list=$(ps axeww -o pid=,command=) || exit 1",
        &format!("list={}", crate::host::sh_quote(listing.trim_end())),
    );
    let output = std::process::Command::new("sh")
        .args(["-c", &script])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "101\n103\n");
    assert!(stop_script().contains("kill $pids"));
}

/// The floor's question runs on this host's `ps`.
#[test]
fn the_floor_can_ask_whether_gradle_daemons_of_builds_run_here() {
    run_here().unwrap();
}
