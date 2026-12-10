use super::*;

#[test]
fn a_question_mark_matches_one_character() {
    assert!(segment_matches("a?c", "abc"));
    assert!(!segment_matches("a?c", "ac"));
}

#[test]
fn a_double_star_segment_matches_any_number_of_segments() {
    let pattern = ["src", "**", "*.rs"];
    assert!(segments_match(&pattern, &["src", "a.rs"]));
    assert!(segments_match(&pattern, &["src", "x", "y", "a.rs"]));
    assert!(!segments_match(&pattern, &["lib", "a.rs"]));
    assert!(!segments_match(&["src", "*.rs"], &["src", "x", "a.rs"]));
}
