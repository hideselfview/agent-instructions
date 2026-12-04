use super::*;

fn facts(top: std::result::Result<Vec<Top>, String>, booted: &[&str]) -> Facts {
    Facts {
        name: "local".to_string(),
        load: Load {
            cores: 14,
            one_minute: 19.24,
        },
        booked: 8,
        memory: "memory pressure normal, 85% free, swap 0M used".to_string(),
        booted: booted.iter().map(|name| name.to_string()).collect(),
        top,
    }
}

#[test]
fn a_hosts_line_gives_its_load_booked_cores_memory_simulators_and_busiest_processes() {
    let top = vec![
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
    ];
    assert_eq!(
        line(&facts(Ok(top), &["builds-1", "builds-2"])),
        "local: load 19.2 on 14 cores, 8 cores booked, memory pressure normal, 85% free, swap 0M used, simulators booted: builds-1, builds-2, busiest: 312% xcodebuild (builds app-build bae main (bae/ios-1)), 140% Chrome (not builds)"
    );
}

#[test]
fn a_host_whose_processes_could_not_be_read_says_so() {
    assert_eq!(
        line(&facts(Err("ssh failed".to_string(),), &[])),
        "local: load 19.2 on 14 cores, 8 cores booked, memory pressure normal, 85% free, swap 0M used, no simulator booted, processes not read: ssh failed"
    );
}

fn row(pid: i32, ppid: i32, percent: f64, command: &str) -> crate::host_scan::Row {
    crate::host_scan::Row {
        pid,
        ppid,
        uid: 501,
        cpu_percent: Some(percent),
        sustained: None,
        cpu_seconds: 1.0,
        age_seconds: 60,
        zombie: false,
        command: command.to_string(),
    }
}

#[test]
fn the_busiest_processes_name_what_each_belongs_to() {
    let rows = [
        row(1, 0, 1.0, "/sbin/launchd"),
        row(
            2,
            1,
            0.5,
            "/usr/local/bin/builds app-build bae main macos-tests",
        ),
        row(3, 2, 300.0, "/usr/bin/xcodebuild test"),
        row(
            4,
            1,
            120.0,
            "/Applications/Chrome.app/Contents/MacOS/Chrome",
        ),
        row(5, 1, 5.0, "/bin/zsh"),
    ];
    let top = top_by_cpu(&rows, 2);
    assert_eq!(top.len(), 2);
    assert_eq!(top[0].program, "xcodebuild");
    assert_eq!(top[0].owner, "builds app-build bae main macos-tests");
    assert_eq!(top[1].program, "Chrome");
    assert_eq!(top[1].owner, "not builds");
}
