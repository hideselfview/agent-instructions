use super::*;

#[test]
fn routine_lines_are_appended_with_their_time() {
    let scratch = crate::testing::Scratch::new("health-log");
    let home = scratch.places().home;
    routine(&home, 1_800_000_000, "released the claim of side-3");
    routine(&home, 1_800_000_060, "closed review 4");
    let text = std::fs::read_to_string(file(&home)).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(
        lines[0].ends_with(" released the claim of side-3"),
        "{text}"
    );
    assert!(lines[1].ends_with(" closed review 4"), "{text}");
}
