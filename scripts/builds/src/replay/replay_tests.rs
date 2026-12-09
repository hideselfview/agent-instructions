use super::*;

#[test]
fn a_rule_is_the_live_rule_with_the_changes_its_words_name() {
    let scratch = crate::testing::Scratch::new("replay-rule-words");
    let places = scratch.places();
    let live = Rule::live(&places).unwrap();
    let rule = rule_named(&places, "p70+line+whole+share+tracks-cpu").unwrap();
    assert_eq!(
        rule,
        Rule {
            booking_percentile: 70,
            line_keeps_hosts: true,
            starts_short_from: None,
            placement: crate::reservations::Placement::MostFreeShare,
            tracks_cpu: true,
            ..live
        }
    );
}

#[test]
fn a_rule_word_the_replay_does_not_know_fails() {
    let scratch = crate::testing::Scratch::new("replay-rule-unknown");
    let error = rule_named(&scratch.places(), "p95").unwrap_err().text();
    assert!(error.contains("p50 to p90, line, no-line"), "{error}");
}

#[test]
fn a_hosts_background_is_its_cpu_use_less_the_recorded_jobs_there() {
    let record = record::Record {
        jobs: vec![record::tests::recorded("side-1", 10_000, 20_000)],
        cpu: BTreeMap::from([(
            crate::host::LOCAL.to_string(),
            vec![(5, 10), (15, 50), (25, 0)],
        )]),
        ..record::Record::default()
    };
    // The job keeps 2 cores busy from 10 s to 20 s; the host has 10 cores.
    assert_eq!(
        background(&record, crate::host::LOCAL, 10),
        [(5_000, 1.0), (15_000, 3.0), (25_000, 0.0)]
    );
}

/// Every file under <dir>, with a digest of its bytes and its modification
/// time, but SQLite's shared-memory and log files of a store, which every
/// reader of the store writes.
fn files_under(
    dir: &std::path::Path,
) -> BTreeMap<std::path::PathBuf, (u64, std::time::SystemTime)> {
    let mut found = BTreeMap::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.to_string_lossy();
            if path.is_dir() {
                folders.push(path);
            } else if !name.ends_with("-shm") && !name.ends_with("-wal") {
                let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
                let mut digest = std::hash::DefaultHasher::new();
                std::hash::Hash::hash(&std::fs::read(&path).unwrap(), &mut digest);
                let digest = std::hash::Hasher::finish(&digest);
                found.insert(path.clone(), (digest, modified));
            }
        }
    }
    found
}

/// A replay reads copies of the stores and takes no use of the install: it
/// leaves every file of the live state as it was, the install's format file
/// among them, adds none, and deletes its copies when it ends.
#[test]
fn a_replay_leaves_every_live_file_as_it_was() {
    let scratch = crate::testing::Scratch::new("replay-live-files");
    let places = scratch.places();
    let store = places.lists.join("demo");
    std::fs::create_dir_all(&store).unwrap();
    let at = crate::text::local_minute_epoch("2026-12-07 10:30").unwrap();
    crate::host_usage::record_cpu_in(&store.join(crate::db::DATABASE), at, "local", 20).unwrap();
    std::fs::create_dir_all(places.install_dir()).unwrap();
    crate::install_gate::stamp_this_format(&places).unwrap();
    let command = crate::command::Command::Replay;
    assert_eq!(command.stores(), crate::install_gate::Stores::Storeless);
    assert!(!command.reads_state());
    let system = scratch.system();
    let before = files_under(&scratch.dir);
    let args: Vec<String> = ["--since", "2026-12-07 10:00", "--until", "2026-12-07 11:00"]
        .map(String::from)
        .to_vec();
    cmd_replay(
        &places,
        &system,
        &crate::args::Args::of(command, &args).unwrap(),
    )
    .unwrap();
    assert_eq!(files_under(&scratch.dir), before);
}

#[test]
fn memfit_joins_the_other_changes_with_a_plus() {
    use crate::reservations::Placement;
    let scratch = crate::testing::Scratch::new("replay-memfit");
    let places = scratch.places();
    let rule = rule_named(&places, "apps-anywhere+memfit+line").unwrap();
    assert_eq!(rule.placement, Placement::MostMemoryLeft);
    assert!(rule.line_keeps_hosts);
    let rule = rule_named(&places, "apps-anywhere+memfit-builds").unwrap();
    assert_eq!(rule.placement, Placement::BuildsMostMemoryLeft);
}

/// Live builds runs the rule the file `live-rule` names, else the default
/// name's rule: every app build on this Mac, a cargo run on m1 whenever it has
/// room, 3 devices booted and never shut down, and an idle device booking
/// 0.5 GB; the replay's `live` is that rule, and `before-2026-12-08` the rule before.
#[test]
fn live_is_the_rule_the_live_rule_file_names() {
    use crate::reservations::IdleDevice;
    let scratch = crate::testing::Scratch::new("replay-live-rule");
    let places = scratch.places();
    let live = rule_named(&places, "live").unwrap();
    assert!(live.apps_on_this_mac && live.cargo_off_this_mac);
    assert_eq!(live.devices_booted, 2);
    assert!(!live.shuts_idle_devices);
    assert_eq!(live.idle_device, IdleDevice::Fixed(2048 << 20));
    let before = rule_named(&places, "before-2026-12-08").unwrap();
    assert_eq!(before, Rule::BASE);
    std::fs::write(places.live_rule_file(), "before-2026-12-08+p70\n").unwrap();
    let named = rule_named(&places, "live").unwrap();
    assert_eq!(
        named,
        Rule {
            booking_percentile: 70,
            ..Rule::BASE
        }
    );
    std::fs::write(places.live_rule_file(), "apps-sometimes\n").unwrap();
    let error = Rule::live(&places).unwrap_err().text();
    assert!(
        error.contains("live-rule") && error.contains("apps-sometimes"),
        "{error}"
    );
}

#[test]
fn the_live_rule_counts_each_platforms_checkouts() {
    let rule = Rule::named(Rule::DEFAULT_NAME).unwrap();
    assert_eq!(
        [
            rule.lane_checkouts.mac,
            rule.lane_checkouts.ios,
            rule.lane_checkouts.android
        ],
        [2, 2, 2]
    );
    let more = Rule::named("checkouts-mac-3+checkouts-web-1").unwrap();
    assert_eq!((more.lane_checkouts.mac, more.lane_checkouts.web), (3, 1));
    assert!(Rule::named("checkouts-mac-0").is_err());
    assert!(Rule::named("checkouts-tv-2").is_err());
}

#[test]
fn the_split_rules_join_with_a_plus() {
    let rule = Rule::named("apps-local+cargo-m1").unwrap();
    assert!(rule.apps_on_this_mac && rule.cargo_off_this_mac);
    let rule = Rule::named("cargo-m1").unwrap();
    assert!(!rule.apps_on_this_mac && rule.cargo_off_this_mac);
}

#[test]
fn apps_local_does_not_join_with_a_rule_that_places_app_builds() {
    let error = Rule::named("memfit+apps-local").unwrap_err().text();
    assert!(error.contains("do not join"), "{error}");
    assert!(Rule::named("memfit-builds+apps-local").is_err());
}
