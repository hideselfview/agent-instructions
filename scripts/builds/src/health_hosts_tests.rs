use super::*;

pub fn facts(name: &str, load_15: f64, free_percent: u32, pressure: Pressure) -> Facts {
    Facts {
        name: name.to_string(),
        load: Load {
            cores: 14,
            one_minute: 19.24,
        },
        load_15,
        jobs: 3,
        memory: Memory {
            free_percent,
            total_bytes: 32 << 30,
            swap_used_mib: 0.0,
            pressure,
            vm: None,
        },
        cpu: Some((61, 28)),
        boot_waits: 1,
        unread: Vec::new(),
        cpu_unmeasured: false,
        booted: vec!["builds-1".to_string(), "builds-2".to_string()],
        top: Ok(vec![
            Top {
                percent: 312.4,
                program: "xcodebuild".to_string(),
                owner: "builds app-build bae main (bae/ios-1)".to_string(),
            },
            Top {
                percent: 140.0,
                program: "Chrome".to_string(),
                owner: "not builds".to_string(),
            },
        ]),
    }
}

#[test]
fn a_hosts_line_gives_its_load_room_memory_cpu_boots_simulators_and_busiest_processes() {
    let reading = Reading::Answered(facts("local", 9.8, 50, Pressure::Normal));
    assert_eq!(
        line(&reading),
        "local: load 19.2 on 14 cores, 9.8 over 15 minutes, room 4.2 cores, 3 jobs running, memory pressure normal, 50% free, swap 0M used, 16.0 GiB free, CPU use 61% over 15 minutes (target 70%), 1 simulator step waited on a boot in 15 minutes, simulators booted: builds-1, builds-2, busiest: 312% xcodebuild (builds app-build bae main (bae/ios-1)), 140% Chrome (not builds)"
    );
}

#[test]
fn a_host_with_no_cpu_record_or_process_reading_says_so() {
    let mut host = facts("local", 9.8, 50, Pressure::Normal);
    host.cpu = None;
    host.boot_waits = 0;
    host.booted.clear();
    host.top = Err("ssh failed".to_string());
    assert_eq!(
        line(&Reading::Answered(host)),
        "local: load 19.2 on 14 cores, 9.8 over 15 minutes, room 4.2 cores, 3 jobs running, memory pressure normal, 50% free, swap 0M used, 16.0 GiB free, CPU use not recorded yet (target 70%), 0 simulator steps waited on a boot in 15 minutes, no simulator booted, processes not read: ssh failed"
    );
}

#[test]
fn a_host_that_gave_no_answer_says_why() {
    assert_eq!(
        line(&Reading::Silent {
            name: "m1".to_string(),
            error: "no route".to_string()
        }),
        "m1: no answer: no route"
    );
}

#[test]
fn a_host_has_room_with_two_cores_left_and_memory_at_rest() {
    assert!(facts("m1", 12.0, 50, Pressure::Normal).has_room());
    assert!(!facts("m1", 12.5, 50, Pressure::Normal).has_room());
    assert!(!facts("m1", 4.0, 50, Pressure::Warning).has_room());
}

#[test]
fn a_host_that_measured_no_cpu_use_says_so_beside_the_missing_record() {
    let mut host = facts("local", 9.8, 50, Pressure::Normal);
    host.cpu = None;
    host.cpu_unmeasured = true;
    assert!(
        line(&Reading::Answered(host))
            .contains("CPU use not measured: the host gave no figure just now (target 70%)")
    );
}
