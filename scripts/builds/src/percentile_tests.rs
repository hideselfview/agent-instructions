use super::percentile;

/// The value at a percent is the first whose rank reaches that share of
/// the list, and a share under one value's worth takes the first.
#[test]
fn a_percentile_is_the_value_at_its_nearest_rank() {
    let sorted: Vec<u32> = (1..=20).collect();
    assert_eq!(percentile(&sorted, 90), 18);
    assert_eq!(percentile(&sorted, 50), 10);
    assert_eq!(percentile(&sorted, 100), 20);
    assert_eq!(percentile(&sorted, 0), 1);
    assert_eq!(percentile(&[7i64, 9, 11], 50), 9);
}
