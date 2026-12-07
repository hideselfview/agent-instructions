use super::*;

#[test]
fn a_rule_is_the_live_rule_with_the_changes_its_words_name() {
    let rule = rule_named("p70+no-line+share+tracks-cpu").unwrap();
    assert_eq!(
        rule,
        Rule {
            booking_percentile: 70,
            line_keeps_hosts: false,
            placement: crate::reservations::Placement::MostFreeShare,
            tracks_cpu: true,
            ..Rule::LIVE
        }
    );
}

#[test]
fn a_rule_word_the_replay_does_not_know_fails() {
    let error = rule_named("p95").unwrap_err().text();
    assert!(error.contains("p50 to p90, no-line"), "{error}");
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
