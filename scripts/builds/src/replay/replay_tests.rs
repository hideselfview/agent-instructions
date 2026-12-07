use super::*;

#[test]
fn a_rule_is_named_by_its_word() {
    let (_, rule) = rule_named("line-keeps-no-host").unwrap();
    assert!(!rule.line_keeps_hosts);
    let error = rule_named("fastest").unwrap_err().text();
    assert!(
        error.contains("live, line-keeps-no-host, starts-short, median-bookings"),
        "{error}"
    );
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
