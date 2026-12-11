use super::*;

fn here(place: Place) -> Here {
    Here {
        host: "m1".to_string(),
        cores: 10,
        core_share: DEFAULT_CORE_SHARE,
        worker_cache_gib: DEFAULT_WORKER_CACHE_GIB,
        simulators: 0,
        signing: false,
        place,
    }
}

const BUILDS: &str = "/h/.local/bin/builds";

/// The worker's config gives its slots as its action limit and its
/// `cpu_count`, the devices builds keeps booted as its `simulator` count, no
/// display, the main pool, the entrypoint of its program folder, what the entrypoint needs
/// to hold an action to its cores and log it, and its stores under the
/// service's folder, with no placeholder left. Its precondition is `builds
/// worker-precondition`, and its drain tells the scheduler to offer it
/// nothing more.
#[test]
fn the_worker_config_counts_cores_and_devices() {
    let mut mac = here(Place::Server { relay: None });
    mac.host = "local".to_string();
    mac.cores = 14;
    mac.simulators = 1;
    mac.signing = true;
    let text = worker_config(
        Role::Worker,
        Path::new("/Volumes/Builds/nativelink"),
        Path::new("/h/.local/lib/builds-services/nativelink/1.9.4-abc"),
        &mac,
        Path::new(BUILDS),
    );
    assert!(!text.contains('@'), "{text}");
    assert!(text.contains(
        "experimental_precondition_script: \"/h/.local/bin/builds worker-precondition\","
    ));
    assert!(text.contains("drain_on_shutdown: true,"));
    assert!(text.contains("name: \"local-\""));
    assert!(text.contains("max_inflight_tasks: 10,"));
    assert!(text.contains("cpu_count: { values: [\"10\"] }"));
    assert!(text.contains("simulator: { values: [\"1\"] }"));
    assert!(text.contains("display: { values: [\"0\"] }"));
    assert!(text.contains("pool: { values: [\"main\"] }"));
    assert!(text.contains("signing: { values: [\"1\"] }"));
    assert!(text.contains(
        "entrypoint: \"/h/.local/lib/builds-services/nativelink/1.9.4-abc/action-entry.sh\""
    ));
    assert!(text.contains("content_path: \"/Volumes/Builds/nativelink/worker/cas\""));
    assert!(text.contains(&format!("max_bytes: {}", 10 * GIB)));
    assert!(text.contains("NL_WORKER: { value: \"local\" }"));
    assert!(text.contains("NL_CPU_COUNT: { property: \"cpu_count\" }"));
    assert!(text.contains("NL_ACTION_DIR: \"action_directory\""));
    assert!(text.contains("NL_LOGS: { value: \"/Volumes/Builds/nativelink/logs\" }"));
    assert!(text.contains("NL_BUILDS: { value: \"/h/.local/bin/builds\" }"));
    assert!(text.contains("NL_BUILD_ROOT: { value: \"/Volumes/Builds\" }"));
    assert!(text.contains("NL_SIMULATORS: { value: \"1\" }"));
}

/// The display worker's config gives it one slot, the cores the Mac's
/// worker leaves, no simulator, a display and the display pool, its stores and work folder in
/// its own folder, the same log of actions, and a precondition that also asks
/// whether the Mac can show windows.
#[test]
fn the_display_worker_takes_one_action_while_the_mac_can_show_windows() {
    let mut mac = here(Place::Server { relay: None });
    mac.host = "local".to_string();
    mac.cores = 14;
    mac.simulators = 1;
    mac.signing = true;
    let root = Path::new("/Volumes/Builds/nativelink");
    let programs = Path::new("/h/.local/lib/builds-services/nativelink/1.9.4-abc");
    let text = worker_config(Role::DisplayWorker, root, programs, &mac, Path::new(BUILDS));
    assert!(!text.contains('@'), "{text}");
    assert!(text.contains("name: \"local-display-\""));
    assert!(text.contains("max_inflight_tasks: 1,"));
    assert!(text.contains("cpu_count: { values: [\"4\"] }"));
    assert!(text.contains("simulator: { values: [\"0\"] }"));
    assert!(text.contains("display: { values: [\"1\"] }"));
    assert!(text.contains("signing: { values: [\"1\"] }"));
    assert!(text.contains("pool: { values: [\"display\"] }"));
    assert!(text.contains("content_path: \"/Volumes/Builds/nativelink/display/worker/cas\""));
    assert!(text.contains("work_directory: \"/Volumes/Builds/nativelink/display/worker/work\""));
    assert!(text.contains("NL_LOGS: { value: \"/Volumes/Builds/nativelink/logs\" }"));
    assert!(text.contains(
        "experimental_precondition_script: \"/h/.local/bin/builds worker-precondition --windows\","
    ));
    assert!(text.contains("drain_on_shutdown: true,"));
    assert_eq!(display_cores(10, 70), 3);
    assert_eq!(display_cores(1, 70), 1);
}

/// The display worker's job runs run.sh's worker in the display worker's
/// folder, so its config, log and lock are its own.
#[test]
fn the_display_worker_runs_as_a_worker_in_its_own_folder() {
    let link = Path::new("/h/.local/lib/builds-services/nativelink/current");
    let root = Path::new("/Volumes/Builds/nativelink");
    let text = job_text(Role::DisplayWorker, &[], link, root);
    assert!(text.contains("<string>local.nativelink-display-worker</string>"));
    assert!(text.contains(
        "    <string>/Volumes/Builds/nativelink/display</string>\n    <string>worker</string>\n  </array>"
    ));
    assert!(
        text.contains(
            "<string>/Volumes/Builds/nativelink/display/logs/worker.launchd.log</string>"
        )
    );
    assert_eq!(
        Role::DisplayWorker.log(root),
        Path::new("/Volumes/Builds/nativelink/display/logs/worker.log")
    );
    assert_eq!(Role::Worker.log(root), root.join("logs/worker.log"));
    assert_eq!(Role::DisplayWorker.worker_name("m1"), "m1-display");
    assert!(REVIVE_SCRIPT.contains("for role in server worker display-worker; do"));
}

/// A worker offers its Mac's share of the cores, rounded, and at least one.
#[test]
fn a_worker_offers_its_macs_share_of_the_cores() {
    assert_eq!(slots(14, DEFAULT_CORE_SHARE), 10);
    assert_eq!(slots(14, 85), 12);
    assert_eq!(slots(10, 80), 8);
    assert_eq!(slots(1, DEFAULT_CORE_SHARE), 1);
    assert_eq!(display_cores(14, 85), 2);
}

/// The summary of an action log gives one row for each kind of action, with
/// the numbers and hashes taken out of its name.
#[test]
fn the_action_summary_sums_by_kind() {
    let scratch = crate::testing::Scratch::new("nativelink-summary");
    let log = scratch.dir.join("actions.log");
    let summary = scratch.dir.join("action-summary.py");
    let line = |what: &str, wall: &str, cpu: &str, peak: &str| {
        format!(
            "end=2026-12-10T13:14:54 tool=rustc what={what} cpu_count=1 \
             wall_s={wall} cpu_s={cpu} peak_in_use_mb={peak} status=0\n"
        )
    };
    let text = [
        line(
            "crates/store/unit_tests-0.params",
            "10.000",
            "30.000",
            "4700",
        ),
        line("crates/store/unit_tests-3.params", "2.000", "2.000", "-"),
        // A line that gave its peak as a footprint counts no peak.
        "end=2026-12-09T13:14:54 tool=rustc what=crates/sync/libsync-158129784.rlib-0.params cpu_count=1 wall_s=1.000 cpu_s=1.000 peak_mb=9000 status=0\n"
            .to_string(),
        line(
            "crates/sync/libsync-158129784.rlib-0.params",
            "4.000",
            "4.000",
            "900",
        ),
    ]
    .concat();
    std::fs::write(&log, text).unwrap();
    let (_, script, _) = SCRIPTS
        .iter()
        .find(|(name, _, _)| *name == "action-summary.py")
        .unwrap();
    std::fs::write(&summary, script).unwrap();
    let out = std::process::Command::new("/usr/bin/python3")
        .arg("-I")
        .arg(&summary)
        .arg(&log)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let rows: Vec<String> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .skip(1)
        .map(|row| row.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(
        rows,
        [
            "2 1 2.7 3.0 10.0 4700 rustc crates/store/unit_tests",
            "2 1 1.0 1.0 4.0 900 rustc crates/sync/libsync.rlib",
        ]
    );
}

/// Given a folder, the summary sums every actions.log below it: the Mac's
/// own and each Linux worker's.
#[test]
fn the_action_summary_sums_every_log_below_a_folder() {
    let scratch = crate::testing::Scratch::new("nativelink-summary-folder");
    let logs = scratch.dir.join("logs");
    for (folder, worker) in [("", "local"), ("cloud/1", "cloud-1")] {
        let folder = logs.join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("actions.log"),
            format!(
                "end=2026-12-10T13:14:54 worker={worker} tool=rustc what=a.rlib cpu_count=1 \
                 wall_s=2.000 cpu_s=2.000 peak_in_use_mb=100 status=0\n"
            ),
        )
        .unwrap();
        std::fs::write(folder.join("worker.log"), "not an action\n").unwrap();
    }
    let (_, script, _) = SCRIPTS
        .iter()
        .find(|(name, _, _)| *name == "action-summary.py")
        .unwrap();
    let summary = scratch.dir.join("action-summary.py");
    std::fs::write(&summary, script).unwrap();
    let out = std::process::Command::new("/usr/bin/python3")
        .arg("-I")
        .arg(&summary)
        .arg(&logs)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let rows: Vec<String> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .skip(1)
        .map(|row| row.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(rows, ["2 1 1.0 1.0 2.0 100 rustc a.rlib"]);
}

/// The summary prints a worker's own CPU from worker-cpu.log: each start's
/// last reading less its first, over the actions that ended between them, so a
/// restart begins another count.
#[test]
fn the_action_summary_gives_a_workers_own_cpu_per_action() {
    let scratch = crate::testing::Scratch::new("nativelink-summary-worker");
    let logs = scratch.dir.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    // 2026-12-10T13:14:54 UTC.
    let at: i64 = 1_796_908_494;
    // The actions end at 13:14:54, 13:17:24 and 13:19:54 UTC.
    let action = |end: &str| {
        format!(
            "end={end} worker=local tool=rustc what=a.rlib cpu_count=1 \
             wall_s=2.000 cpu_s=2.000 peak_in_use_mb=100 status=0\n"
        )
    };
    std::fs::write(
        logs.join("actions.log"),
        [
            action("2026-12-10T13:14:54"),
            action("2026-12-10T13:17:24"),
            action("2026-12-10T13:19:54"),
        ]
        .concat(),
    )
    .unwrap();
    let reading = |offset: i64, started: i64, cpu: f64| {
        format!(
            "at={} worker=local pid=7 started={started} cpu_s={cpu:.3}\n",
            at + offset
        )
    };
    std::fs::write(
        logs.join("worker-cpu.log"),
        [
            reading(-100, 1, 10.0),
            reading(100, 1, 30.0),
            reading(200, 2, 1.0),
            reading(400, 2, 5.0),
        ]
        .concat(),
    )
    .unwrap();
    let (_, script, _) = SCRIPTS
        .iter()
        .find(|(name, _, _)| *name == "action-summary.py")
        .unwrap();
    let summary = scratch.dir.join("action-summary.py");
    std::fs::write(&summary, script).unwrap();
    let out = std::process::Command::new("/usr/bin/python3")
        .arg("-I")
        .arg(&summary)
        .arg(&logs)
        .env("TZ", "UTC")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let last = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .last()
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    // 24 s of CPU in 400 s, over the two actions inside the readings.
    assert_eq!(last, "24 0.1 2 12.00 216 local");
}

/// A new device count rewrites only the two lines of the worker's config
/// that give it: its `simulator` count and the entrypoint's.
#[test]
fn a_device_count_changes_only_the_simulator_count() {
    let root = Path::new("/Volumes/Builds/nativelink");
    let programs = Path::new("/p");
    let mut mac = here(Place::Server { relay: None });
    let builds = Path::new(BUILDS);
    let before = worker_config(Role::Worker, root, programs, &mac, builds);
    // A host's worker states that it cannot sign.
    assert!(before.contains("signing: { values: [\"0\"] }"));
    mac.simulators = 2;
    let after = worker_config(Role::Worker, root, programs, &mac, builds);
    let changed: Vec<(&str, &str)> = before
        .lines()
        .zip(after.lines())
        .filter(|(old, new)| old != new)
        .collect();
    assert_eq!(
        changed,
        [
            (
                "          simulator: { values: [\"0\"] },",
                "          simulator: { values: [\"2\"] },"
            ),
            (
                "          NL_SIMULATORS: { value: \"0\" },",
                "          NL_SIMULATORS: { value: \"2\" },"
            )
        ]
    );
}

/// The server's config keeps its stores under the service's folder with the
/// caps, listens on 127.0.0.1 alone, serves the admin endpoint that lists
/// the workers, declares the workers' pool exact, and holds a worker for an
/// action that asks for more cores than younger actions leave free.
#[test]
fn the_server_config_caps_its_stores_and_listens_on_loopback() {
    let text = server_config(Path::new("/Volumes/Builds/nativelink"));
    assert!(!text.contains('@'), "{text}");
    assert!(text.contains(&format!(
        "eviction_policy: {{ max_bytes: {}, evict_bytes: {} }}",
        230 * GIB,
        10 * GIB
    )));
    assert!(text.contains(&format!("eviction_policy: {{ max_bytes: {} }}", 2 * GIB)));
    assert!(
        text.contains(
            "reservation_hold: { hold_after_s: 10, max_hold_s: 600, max_held_workers: 2 },"
        )
    );
    assert!(text.contains("socket_address: \"127.0.0.1:50051\""));
    assert!(text.contains("socket_address: \"127.0.0.1:50061\""));
    assert!(!text.contains("10.77"));
    assert!(text.contains("name: \"MAIN\""));
    assert!(crate::nativelink_workers::PATH.contains("/MAIN/"));
    assert!(text.contains("admin: {}"));
    assert!(text.contains("pool: \"exact\","));
}

/// Each job runs Apple's bash on run.sh through the `current` link, so the
/// job's file never names a program folder, and the relay of a Mac without
/// the server carries its connections to the server's Mac's cable address.
#[test]
fn the_job_runs_bash_on_the_current_link() {
    let link = Path::new("/h/.local/lib/builds-services/nativelink/current");
    let root = Path::new("/Volumes/Builds/nativelink");
    let host = here(Place::Client {
        server: Ipv4Addr::new(10, 77, 0, 1),
    });
    let jobs = host.jobs();
    assert_eq!(
        jobs.iter().map(|(role, _)| *role).collect::<Vec<_>>(),
        [Role::Relay, Role::Worker, Role::DisplayWorker]
    );
    let text = job_text(Role::Relay, &jobs[0].1, link, root);
    assert!(text.contains("<string>local.nativelink-relay</string>"));
    assert!(text.contains(
        "    <string>/bin/bash</string>\n    <string>/h/.local/lib/builds-services/nativelink/current/run.sh</string>\n    <string>/Volumes/Builds/nativelink</string>\n    <string>relay</string>\n    <string>127.0.0.1</string>\n    <string>10.77.0.1</string>\n  </array>"
    ));
    assert!(text.contains("<string>/Volumes/Builds/nativelink/logs/relay.launchd.log</string>"));
    assert!(text.contains("<string>Aqua</string>"));
    assert!(!text.contains('@'), "{text}");
    let worker = job_text(Role::Worker, &[], link, root);
    assert!(!worker.contains("1.9.4"));
    assert!(worker.contains("<string>worker</string>\n  </array>"));
}

/// The server's Mac runs the server and its workers, and a relay from its
/// cable address only when there are other Macs.
#[test]
fn this_mac_runs_a_relay_only_with_hosts() {
    let alone = here(Place::Server { relay: None });
    assert_eq!(
        alone
            .jobs()
            .iter()
            .map(|(role, _)| *role)
            .collect::<Vec<_>>(),
        [Role::Server, Role::Worker, Role::DisplayWorker]
    );
    let joined = here(Place::Server {
        relay: Some(Ipv4Addr::new(10, 77, 0, 1)),
    });
    let jobs = joined.jobs();
    assert_eq!(
        jobs.iter().map(|(role, _)| *role).collect::<Vec<_>>(),
        [Role::Server, Role::Relay, Role::Worker, Role::DisplayWorker]
    );
    assert_eq!(jobs[1].1, ["10.77.0.1", "127.0.0.1"]);
}

/// The program folder's key names the release and changes with the
/// scripts it holds.
#[test]
fn the_program_key_names_the_release_and_the_scripts() {
    let key = program_key();
    assert!(key.starts_with("1.9.4-"), "{key}");
    assert_eq!(key.len(), "1.9.4-".len() + 12);
    assert_eq!(key, program_key());
}

/// The link names the folder of a key, and a second point at the same key
/// changes nothing; once the jobs run that folder, the other folders go and
/// the link stays.
#[test]
fn the_link_names_the_new_folder_and_outlives_the_old_ones() {
    let scratch = crate::testing::Scratch::new("nativelink-link");
    let home = scratch.dir.join("home");
    let held = crate::service_program::hold(&home, SERVICE).unwrap();
    let fill_with =
        |text: &'static str| move |dir: &Path| crate::whole_file::write(&dir.join("run.sh"), text);
    let old = held.put_folder("1.9.3-old", fill_with("old")).unwrap();
    let new = held.put_folder("1.9.4-new", fill_with("new")).unwrap();
    assert_eq!(
        held.put_folder("1.9.4-new", fill_with("other")).unwrap(),
        new
    );
    assert_eq!(std::fs::read_to_string(new.join("run.sh")).unwrap(), "new");
    let link = crate::service_program::programs_dir(&home, SERVICE).join(CURRENT);
    assert!(point(&link, "1.9.3-old").unwrap());
    assert!(point(&link, "1.9.4-new").unwrap());
    assert!(!point(&link, "1.9.4-new").unwrap());
    assert_eq!(std::fs::read_to_string(link.join("run.sh")).unwrap(), "new");
    held.remove_others(&["1.9.4-new"]).unwrap();
    assert!(!old.exists());
    assert!(new.is_dir());
    assert_eq!(std::fs::read_link(&link).unwrap(), Path::new("1.9.4-new"));
}

/// A folder whose fill fails is not put in place, so a later install fills
/// it again.
#[test]
fn a_failed_fill_leaves_no_folder() {
    let scratch = crate::testing::Scratch::new("nativelink-fill");
    let home = scratch.dir.join("home");
    let held = crate::service_program::hold(&home, SERVICE).unwrap();
    let error = held
        .put_folder("1.9.4-x", |dir| {
            crate::whole_file::write(&dir.join("nativelink"), "part")?;
            fail!("the download failed")
        })
        .unwrap_err()
        .text();
    assert!(error.contains("the download failed"), "{error}");
    let dir = crate::service_program::programs_dir(&home, SERVICE);
    let left: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name != ".lock")
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// READY holds the remote config's lines with the workers' Xcode build,
/// which is the first Xcode run.sh lists.
#[test]
fn ready_holds_the_remote_config() {
    let inputs = "xcode 27B52 27.2 /Applications/Xcode.app/Contents/Developer\nxcode 26E1 26.4 /Applications/Xcode-26.app/Contents/Developer\n";
    let text = ready_text(xcode_build(inputs).unwrap());
    assert!(text.contains("build:remote --remote_executor=grpc://127.0.0.1:50051\n"));
    assert!(text.contains("build:remote --remote_default_exec_properties=xcode_build=27B52\n"));
    assert!(text.contains("build:remote --remote_local_fallback=false\n"));
    // A running build waits out a restart of the server.
    assert!(text.contains("build:remote --remote_retries=30\n"));
    assert!(text.contains("build:remote --remote_retry_max_delay=10s\n"));
    // Every action asks for one core unless its target asks for more.
    assert!(text.contains("build:remote --remote_default_exec_properties=cpu_count=1\n"));
    // Every action asks for the Mac's worker unless its target asks for the
    // display worker.
    assert!(text.contains("build:remote --remote_default_exec_properties=pool=main\n"));
    assert!(
        text.lines()
            .all(|line| line.starts_with("build:remote --") || line.starts_with('#'))
    );
    assert!(xcode_build("").is_err());
}

/// What `networksetup -getinfo` prints for a cable with a manual address,
/// and for a service with no address.
#[test]
fn reads_a_network_services_address() {
    let cable = "Manual Configuration\nIP address: 10.77.0.1\nSubnet mask: 255.255.255.0\nRouter: (null)\nIPv6: Automatic\nIPv6 IP address: none\nIPv6 Router: none\n";
    let (own, mask) = parse_service_info(cable).unwrap();
    assert_eq!(own, Ipv4Addr::new(10, 77, 0, 1));
    assert!(same_subnet(own, mask, Ipv4Addr::new(10, 77, 0, 2)));
    assert!(!same_subnet(own, mask, Ipv4Addr::new(10, 78, 0, 2)));
    assert_eq!(
        parse_service_info("DHCP Configuration\nIP address: none\nSubnet mask: none\n"),
        None
    );
}

/// The address the stand-in networksetup gives for the service on the
/// host's network is the one this Mac faces the host at.
#[test]
fn finds_the_address_that_faces_a_host() {
    let scratch = crate::testing::Scratch::new("nativelink-facing");
    let bin = scratch.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    crate::whole_file::write_executable(
        &bin.join("networksetup"),
        "#!/bin/sh\ncase \"$1 $2\" in\n'-listallnetworkservices ') printf 'An asterisk (*) denotes that a network service is disabled.\\nWi-Fi\\n*Thunderbolt Bridge\\n' ;;\n'-getinfo Wi-Fi') printf 'DHCP Configuration\\nIP address: 192.168.1.5\\nSubnet mask: 255.255.255.0\\n' ;;\n'-getinfo Thunderbolt Bridge') printf 'Manual Configuration\\nIP address: 10.77.0.1\\nSubnet mask: 255.255.255.0\\n' ;;\n*) exit 4 ;;\nesac\n",
    )
    .unwrap();
    let system = System::StandIn(bin);
    assert_eq!(
        facing(&system, Ipv4Addr::new(10, 77, 0, 2)).unwrap(),
        Ipv4Addr::new(10, 77, 0, 1)
    );
    let error = facing(&system, Ipv4Addr::new(172, 16, 0, 2))
        .unwrap_err()
        .text();
    assert!(error.contains("172.16.0.2"), "{error}");
}

/// The record of the server's Mac places every Mac: with no record this Mac
/// serves on its cable address and a host's relay reaches it there; with
/// m1 recorded, m1 serves on its address and this Mac's relay reaches it.
/// setup-here's words give a host its place back.
#[test]
fn the_record_places_the_server_and_the_relays() {
    let scratch = crate::testing::Scratch::new("nativelink-place");
    let places = scratch.places();
    let hosts = crate::host::hosts_file(&places);
    std::fs::create_dir_all(hosts.parent().unwrap()).unwrap();
    std::fs::write(&hosts, "m1 dmitry@10.77.0.2 10\n").unwrap();
    let bin = scratch.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    crate::whole_file::write_executable(
        &bin.join("networksetup"),
        "#!/bin/sh\ncase \"$1 $2\" in\n'-listallnetworkservices ') printf 'An asterisk (*) denotes that a network service is disabled.\\nThunderbolt Bridge\\n' ;;\n'-getinfo Thunderbolt Bridge') printf 'Manual Configuration\\nIP address: 10.77.0.1\\nSubnet mask: 255.255.255.0\\n' ;;\n*) exit 4 ;;\nesac\n",
    )
    .unwrap();
    let system = System::StandIn(bin);
    let cable = Ipv4Addr::new(10, 77, 0, 1);
    let m1 = Ipv4Addr::new(10, 77, 0, 2);
    assert_eq!(
        Place::of(&places, &system, "local").unwrap(),
        Place::Server { relay: Some(cable) }
    );
    assert_eq!(
        Place::of(&places, &system, "m1").unwrap(),
        Place::Client { server: cable }
    );
    crate::nativelink_server::record(&places, "m1").unwrap();
    assert_eq!(
        Place::of(&places, &system, "local").unwrap(),
        Place::Client { server: m1 }
    );
    let serving = Place::of(&places, &system, "m1").unwrap();
    assert_eq!(serving, Place::Server { relay: Some(m1) });
    assert_eq!(
        serving.words(),
        " --nativelink-server 10.77.0.2 --nativelink-serves"
    );
    let args = |words: &[&str]| {
        crate::args::Args::of(
            crate::command::Command::Host(crate::command::host::SetupHere),
            &words
                .iter()
                .map(|word| word.to_string())
                .collect::<Vec<_>>(),
        )
        .unwrap()
    };
    assert_eq!(
        Place::of_args(&args(&[
            "--nativelink-server",
            "10.77.0.2",
            "--nativelink-serves"
        ]))
        .unwrap(),
        serving
    );
    assert_eq!(
        Place::of_args(&args(&["--nativelink-server", "10.77.0.1"])).unwrap(),
        Place::Client { server: cable }
    );
    assert!(Place::of_args(&args(&[])).is_err());
}

/// This Mac's relay faces each host at its IPv4 address.
#[test]
fn a_host_needs_an_ipv4_target() {
    let host = |target: &str| crate::host::Host {
        name: "m1".to_string(),
        target: Some(target.to_string()),
        cores: 10,
    };
    assert_eq!(
        host_address(&host("dmitry@10.77.0.2")).unwrap(),
        Ipv4Addr::new(10, 77, 0, 2)
    );
    assert!(host_address(&host("dmitry@m1.local")).is_err());
}

/// The worker waits for the install's lock before it starts, and runs the
/// binary of the folder run.sh is in.
#[test]
fn run_sh_waits_for_the_lock_and_runs_its_own_folders_binary() {
    let worker = RUN.split("worker)\n").nth(1).unwrap();
    let lock = worker.find("lockf -k \"$ROOT/run/worker.hold\"").unwrap();
    let exec = worker.find("exec \"$HERE/nativelink\"").unwrap();
    assert!(lock < exec);
    assert!(RUN.contains("HERE=$(cd \"$(dirname \"$0\")\" && pwd -P)"));
}

/// The fix's script loads again a job that launchd has loaded with no
/// process, and leaves a running job and a job with no file alone.
#[test]
fn the_fix_loads_a_job_with_no_process_again() {
    let scratch = crate::testing::Scratch::new("nativelink-revive");
    let home = scratch.dir.join("home");
    let agents = home.join("Library/LaunchAgents");
    std::fs::create_dir_all(&agents).unwrap();
    for role in ["server", "worker"] {
        std::fs::write(agents.join(format!("local.nativelink-{role}.plist")), "").unwrap();
    }
    let bin = scratch.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let calls = scratch.dir.join("calls");
    crate::whole_file::write_executable(
        &bin.join("launchctl"),
        format!(
            "#!/bin/sh\necho \"$*\" >> '{calls}'\ncase \"$1 $2\" in\n'bootout '*) touch '{calls}.out' ;;\n*server) [ \"$1\" = print ] && printf '\\tstate = running\\n' ;;\n*worker) if [ \"$1\" = print ]; then [ -e '{calls}.out' ] && exit 113; printf '\\tstate = not running\\n\\t\\tstate = running\\n'; fi ;;\nesac\nexit 0\n",
            calls = calls.display()
        ),
    )
    .unwrap();
    let output = System::StandIn(bin)
        .sh(REVIVE_SCRIPT)
        .env("HOME", &home)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "loaded local.nativelink-worker again: launchd had it loaded with no process (state not running)\n"
    );
    let calls = std::fs::read_to_string(&calls).unwrap();
    assert!(calls.contains("bootstrap gui/"), "{calls}");
    assert!(
        !calls.contains("bootout gui/501/local.nativelink-server"),
        "{calls}"
    );
}

/// A running process's arguments name its program folder: the server's and
/// the worker's binary, the relay's relay.py; the `current` link names none.
#[test]
fn finds_the_folder_a_process_runs_from() {
    let dir = Path::new("/h/.local/lib/builds-services/nativelink");
    assert_eq!(
        folder_in(
            "/h/.local/lib/builds-services/nativelink/1.9.4-abc/nativelink /Volumes/Builds/nativelink/conf/worker.json5",
            dir
        ),
        Some(dir.join("1.9.4-abc"))
    );
    assert_eq!(
        folder_in(
            "/usr/bin/python3 -I /h/.local/lib/builds-services/nativelink/1.9.4-def/relay.py 10.77.0.1 127.0.0.1 50051 50061",
            dir
        ),
        Some(dir.join("1.9.4-def"))
    );
    assert_eq!(
        folder_in(
            "/bin/bash /h/.local/lib/builds-services/nativelink/current/run.sh /Volumes/Builds/nativelink relay",
            dir
        ),
        None
    );
}

/// A change to the worker's scripts restarts only the worker; a change to
/// run.sh restarts every role, and a folder that lacks a file counts as
/// different.
#[test]
fn a_worker_script_change_restarts_only_the_worker() {
    let scratch = crate::testing::Scratch::new("nativelink-same");
    let (old, new) = (scratch.dir.join("old"), scratch.dir.join("new"));
    for dir in [&old, &new] {
        std::fs::create_dir_all(dir).unwrap();
        for name in ["nativelink", "run.sh", "relay.py", "action-entry.sh"] {
            std::fs::write(dir.join(name), name).unwrap();
        }
    }
    std::fs::write(new.join("action-entry.sh"), "changed").unwrap();
    assert!(runs_the_same(Role::Server, &old, &new).unwrap());
    assert!(runs_the_same(Role::Relay, &old, &new).unwrap());
    assert!(!runs_the_same(Role::Worker, &old, &new).unwrap());
    assert!(!runs_the_same(Role::DisplayWorker, &old, &new).unwrap());
    std::fs::write(new.join("run.sh"), "changed").unwrap();
    assert!(!runs_the_same(Role::Server, &old, &new).unwrap());
    std::fs::remove_file(old.join("relay.py")).unwrap();
    std::fs::write(new.join("run.sh"), "run.sh").unwrap();
    assert!(!runs_the_same(Role::Relay, &old, &new).unwrap());
}

/// A cloud box's worker is a Linux worker named for its box, with the slots
/// its boot script sets, the tunnel's forwards, a 300 GiB store and none of a
/// Mac worker's lines or comments.
#[test]
fn a_cloud_box_worker_is_a_linux_worker_on_the_tunnel() {
    let text = cloud_worker_config(2);
    assert!(!text.contains('@'), "{text}");
    assert!(text.contains("name: \"cloud-2-\""));
    assert!(text.contains("max_inflight_tasks: \"${NL_SLOTS}\","));
    assert!(text.contains("OSFamily: { values: [\"linux\"] },"));
    assert!(text.contains("cpu_arch: { values: [\"x86_64\"] },"));
    assert!(text.contains("cpu_count: { values: [\"${NL_SLOTS}\"] },"));
    assert!(text.contains("pool: { values: [\"main\"] },"));
    assert!(text.contains("simulator: { values: [\"0\"] },"));
    assert!(text.contains("display: { values: [\"0\"] },"));
    assert!(text.contains("signing: { values: [\"0\"] },"));
    assert!(text.contains("host: { values: [\"cloud-2\"] },"));
    assert_eq!(text.matches("grpc://127.0.0.1:50051").count(), 2);
    assert!(text.contains("uri: \"grpc://127.0.0.1:50061\""));
    assert!(text.contains(&format!(
        "max_bytes: {}, evict_bytes: {}",
        300 * GIB,
        30 * GIB
    )));
    assert!(text.contains("content_path: \"/var/lib/builds/worker/cas\""));
    assert!(text.contains("entrypoint: \"/var/lib/builds/opt/bin/action-entry.sh\""));
    assert!(text.contains("NL_WORKER: { value: \"cloud-2\" },"));
    assert!(text.contains("NL_BUILDS: { value: \"/var/lib/builds/opt/bin/builds\" },"));
    assert!(text.contains("NL_LOGS: { value: \"/var/lib/builds/logs\" },"));
    for mac_only in [
        "xcode",
        "NL_XCODES",
        "NL_SIMULATORS",
        "NL_BUILD_ROOT",
        "precondition",
    ] {
        assert!(!text.contains(mac_only), "{mac_only}: {text}");
    }
    let comments = text
        .lines()
        .filter(|line| line.trim_start().starts_with("//"));
    assert_eq!(comments.count(), 1, "{text}");
}

#[test]
fn the_linux_pin_is_the_macs_release() {
    assert!(LINUX_URL.contains(VERSION), "{LINUX_URL}");
    assert_eq!(LINUX_BINARY_SHA256.len(), 64);
}

/// A Mac's worker keeps as many GiB of inputs as its Mac's record says, and
/// its display worker the default, since it has a store of its own.
#[test]
fn a_worker_keeps_its_mac_s_cache_and_the_display_worker_the_default() {
    let mut mac = here(Place::Server { relay: None });
    mac.worker_cache_gib = 60;
    let config = |role| {
        worker_config(
            role,
            Path::new("/Volumes/Builds/nativelink"),
            Path::new("/p"),
            &mac,
            Path::new(BUILDS),
        )
    };
    assert!(config(Role::Worker).contains("max_bytes: 64424509440, evict_bytes: 1073741824"));
    assert!(config(Role::DisplayWorker).contains("max_bytes: 10737418240, evict_bytes"));
}

/// Only this Mac's main worker places inputs from the directory cache, in a
/// folder of its own on the store's volume.
#[test]
fn only_this_mac_s_main_worker_has_the_directory_cache() {
    let mut mac = here(Place::Server { relay: None });
    let config = |mac: &Here, role| {
        worker_config(
            role,
            Path::new("/Volumes/Builds/nativelink"),
            Path::new("/p"),
            mac,
            Path::new(BUILDS),
        )
    };
    assert!(!config(&mac, Role::Worker).contains("directory_cache"));
    mac.host = "local".to_string();
    let text = config(&mac, Role::Worker);
    assert!(!text.contains('@'), "{text}");
    assert!(text.contains(
        "directory_cache: { cache_root: \"/Volumes/Builds/nativelink/worker/directory-cache\", max_entries: 10000, experimental_subtree_caching: true, experimental_clone_executables: true },"
    ));
    assert!(!config(&mac, Role::DisplayWorker).contains("directory_cache"));
    assert!(!cloud_worker_config(1).contains("directory_cache"));
}
