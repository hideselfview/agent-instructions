use super::*;

#[test]
fn the_text_counts_each_groups_findings_by_how_they_were_settled() {
    let findings = [
        Finding {
            group: "Errors".into(),
            settled: Some("confirmed".into()),
            closed: true,
        },
        Finding {
            group: "Errors".into(),
            settled: Some("dropped".into()),
            closed: false,
        },
    ];
    let text = text(&findings.iter().collect::<Vec<_>>());
    assert!(
        text.contains("   1 confirmed     1 dropped     0 not settled     1 closed  Errors"),
        "{text}"
    );
}
