use super::*;
use crate::testing::Scratch;
use std::fs::FileTimes;

const HOUR: Duration = Duration::from_secs(3600);

/// Writes <bytes> zeros to <dir>/<name>, last used <age> before <now>.
fn file(dir: &Path, name: &str, bytes: usize, age: Duration, now: SystemTime) {
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, vec![0; bytes]).unwrap();
    let used = now - age;
    let times = FileTimes::new().set_accessed(used).set_modified(used);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(times)
        .unwrap();
}

fn record() -> Record {
    Record {
        host: "m1".to_string(),
        address: "10.77.0.2".parse().unwrap(),
    }
}

#[test]
fn the_record_round_trips_and_none_removes_it() {
    let scratch = Scratch::new("shared-cache-record");
    let places = scratch.places();
    assert_eq!(read(&places).unwrap(), None);
    write(&places, Some(&record())).unwrap();
    assert_eq!(read(&places).unwrap(), Some(record()));
    write(&places, None).unwrap();
    assert_eq!(read(&places).unwrap(), None);
}

#[test]
fn only_the_recorded_mac_serves_and_a_linux_host_takes_no_part() {
    let record = record();
    let role = |name, os| Role::of(Some(&record), name, os);
    assert!(role("m1", Os::Mac).unwrap().serves);
    assert!(!role("local", Os::Mac).unwrap().serves);
    assert_eq!(role("box", Os::Linux), None);
    assert_eq!(Role::of(None, "m1", Os::Mac), None);
    assert_eq!(
        role("m1", Os::Mac).unwrap().words(),
        " --cache 10.77.0.2 --serve"
    );
    assert_eq!(
        role("local", Os::Mac).unwrap().endpoint(),
        "http://10.77.0.2:4227"
    );
}

#[test]
fn the_server_listens_only_on_the_cables_address() {
    let text = httpd_conf(
        "10.77.0.2".parse().unwrap(),
        Path::new("/v/caches/sccache-shared"),
        Path::new("/v/.sccache-shared"),
        Path::new("/h/log"),
    );
    assert!(text.contains("\nListen 10.77.0.2:4227\n"));
    assert!(text.contains("DocumentRoot \"/v/caches/sccache-shared\""));
    assert!(!text.contains("0.0.0.0"));
}

#[test]
fn the_prune_deletes_what_a_day_idle_then_the_least_recently_used_over_the_cap() {
    let scratch = Scratch::new("shared-cache-prune");
    let dir = scratch.dir.join("data");
    let now = SystemTime::now();
    file(&dir, "a/old", 100, 30 * HOUR, now);
    file(&dir, "b/older-of-the-rest", 100, 5 * HOUR, now);
    file(&dir, "c/newer", 100, 2 * HOUR, now);
    file(&dir, "d/newest", 100, HOUR, now);
    let pruned = prune_dir(&dir, 200, 24 * HOUR, now, Run::Dry).unwrap();
    assert_eq!((pruned.files, pruned.bytes), (2, 200));
    assert!(dir.join("a/old").exists(), "a dry run deletes nothing");
    let pruned = prune_dir(&dir, 200, 24 * HOUR, now, Run::Real).unwrap();
    assert_eq!((pruned.files, pruned.bytes), (2, 200));
    assert!(!dir.join("a/old").exists());
    assert!(!dir.join("b/older-of-the-rest").exists());
    assert!(dir.join("c/newer").exists() && dir.join("d/newest").exists());
    assert_eq!(
        epoch(pruned.newest_used.unwrap()) / 60,
        epoch(now - 5 * HOUR) / 60,
        "the newest deleted file was used 5 hours ago"
    );
}

#[test]
fn the_usage_counts_the_bytes_idle_for_an_hour_six_and_twelve() {
    let scratch = Scratch::new("shared-cache-usage");
    let dir = scratch.dir.join("data");
    let now = SystemTime::now();
    file(&dir, "a", 10, Duration::from_secs(60), now);
    file(&dir, "b", 20, 2 * HOUR, now);
    file(&dir, "c", 40, 7 * HOUR, now);
    file(&dir, "d", 80, 13 * HOUR, now);
    let usage = usage(&dir, now).unwrap();
    assert_eq!(usage.files, 4);
    assert_eq!(usage.bytes, 150);
    assert_eq!(usage.idle_bytes, [140, 120, 80]);
}

#[test]
fn the_servers_job_is_a_file_of_its_own() {
    let text = plist(Path::new("/v/.sccache-shared/httpd.conf"));
    assert!(text.contains("<string>local.sccache-shared</string>"));
    assert!(text.contains("<string>/v/.sccache-shared/httpd.conf</string>"));
    assert_ne!(LABEL, crate::service_manager::LABEL);
}

/// A server on a free port that answers each request with <reply>, or never
/// answers when <reply> is None.
fn server(reply: Option<&'static str>) -> SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            std::thread::spawn(move || {
                let mut request = [0u8; 64];
                let _ = std::io::Read::read(&mut stream, &mut request);
                match reply {
                    Some(reply) => {
                        let _ = stream.write_all(reply.as_bytes());
                    }
                    None => std::thread::sleep(Duration::from_secs(5)),
                }
            });
        }
    });
    address
}

#[test]
fn a_server_that_answers_with_any_status_answers() {
    let limit = Duration::from_millis(500);
    assert!(answers_at(
        server(Some("HTTP/1.0 404 Not Found\r\n\r\n")),
        limit
    ));
    assert!(answers_at(server(Some("HTTP/1.1 200 OK\r\n\r\n")), limit));
}

#[test]
fn a_server_that_is_stopped_or_hung_does_not_answer_within_the_limit() {
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    };
    let limit = Duration::from_millis(200);
    let start = Instant::now();
    assert!(!answers_at(closed, limit));
    assert!(!answers_at(server(None), limit));
    assert!(!answers_at(server(Some("not http")), limit));
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn health_says_what_to_run_when_the_server_does_not_answer() {
    assert_eq!(down_finding(None, false), None);
    assert_eq!(down_finding(Some(&record()), true), None);
    let advice = down_finding(Some(&record()), false).unwrap();
    assert!(
        advice
            .text
            .contains("host m1 does not answer at 10.77.0.2:4227")
    );
    assert_eq!(
        advice.command.as_deref(),
        Some("builds host cache-server m1 10.77.0.2")
    );
}

#[test]
fn a_mac_script_points_the_run_at_the_second_server_only_when_the_probe_fails() {
    let role = Role {
        address: "127.0.0.1".parse().unwrap(),
        serves: false,
    };
    let script = role.probe_script();
    assert!(script.contains("curl -s -m 0.2 -o /dev/null http://127.0.0.1:4227/"));
    let run = |curl_exit: i32| {
        // A curl that exits with <curl_exit> stands in for the real one.
        let scratch = Scratch::new("probe-script");
        let curl = scratch.dir.join("curl");
        std::fs::write(&curl, format!("#!/bin/sh\nexit {curl_exit}\n")).unwrap();
        std::fs::set_permissions(&curl, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("{script}printf '%s' \"$SCCACHE_SERVER_PORT\""))
            .env("PATH", format!("{}:/usr/bin:/bin", scratch.dir.display()))
            .env_remove("SCCACHE_SERVER_PORT")
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    assert_eq!(run(0), "");
    assert_eq!(
        run(7),
        if cfg!(target_os = "macos") {
            "4228"
        } else {
            ""
        }
    );
}
