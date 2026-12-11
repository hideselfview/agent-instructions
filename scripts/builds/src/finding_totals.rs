//! What a card's reviews caught: each review finding with how it was settled.
//! `builds item times` counts them over the cards that landed lately
//! (card_profile.rs).

use std::collections::BTreeMap;
use std::fmt::Write;

/// A finding of a review run on a card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub group: String,
    /// `confirmed` or `dropped` as it counts now (a second settle as
    /// dropped counts), or None while nobody settled it.
    pub settled: Option<String>,
    /// Did a later review run close it, the change having fixed it?
    pub closed: bool,
}

/// Each review group's findings among <findings> and how they were settled,
/// the groups with the most confirmed findings first.
pub fn text(findings: &[&Finding]) -> String {
    let mut out = String::new();
    let mut groups: BTreeMap<&str, [usize; 4]> = BTreeMap::new();
    for finding in findings {
        let counts = groups.entry(finding.group.as_str()).or_default();
        match finding.settled.as_deref() {
            Some("confirmed") => counts[0] += 1,
            Some(_) => counts[1] += 1,
            None => counts[2] += 1,
        }
        if finding.closed {
            counts[3] += 1;
        }
    }
    let _ = writeln!(
        out,
        "review findings by rule group (confirmed, dropped, not settled, and confirmed ones a later review closed after a fix)"
    );
    let mut groups: Vec<(&str, [usize; 4])> = groups.into_iter().collect();
    groups.sort_by_key(|(_, counts)| std::cmp::Reverse(counts[0]));
    for (group, counts) in groups {
        let _ = writeln!(
            out,
            "  {:>4} confirmed  {:>4} dropped  {:>4} not settled  {:>4} closed  {group}",
            counts[0], counts[1], counts[2], counts[3],
        );
    }
    out
}

#[cfg(test)]
#[path = "finding_totals_tests.rs"]
mod tests;
