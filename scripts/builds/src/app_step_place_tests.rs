use super::*;

/// The copy of the outputs counts at the link's rate.
#[test]
fn the_outputs_copy_counts_at_the_links_rate() {
    assert_eq!(
        away_extra(Some(1_600_000_000)),
        crate::token_place::Extra(Duration::from_secs(2))
    );
}

/// A step with no outputs in the build's tree yet adds nothing.
#[test]
fn a_step_with_no_outputs_yet_adds_nothing() {
    assert_eq!(away_extra(None), crate::token_place::Extra::default());
}
