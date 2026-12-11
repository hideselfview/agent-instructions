use super::*;

fn types(quota: u64) -> Vec<&'static str> {
    types_within(quota).collect()
}

#[test]
fn a_quota_of_0_vcpus_covers_no_box() {
    assert_eq!(boxes(0), None);
    assert_eq!(types(0), [""; 0]);
}

#[test]
fn a_quota_of_16_vcpus_covers_one_box_of_16() {
    assert_eq!(boxes(16), Some((16, 1)));
    assert_eq!(types(16), ["c7a.4xlarge", "c6a.4xlarge"]);
}

#[test]
fn a_quota_of_40_vcpus_covers_one_box_of_32_and_asks_for_c7a_first() {
    assert_eq!(boxes(40), Some((32, 1)));
    assert_eq!(
        types(40),
        [
            "c7a.8xlarge",
            "c6a.8xlarge",
            "m7a.8xlarge",
            "m6a.8xlarge",
            "c7a.4xlarge",
            "c6a.4xlarge",
        ]
    );
}

#[test]
fn a_quota_of_500_vcpus_covers_ten_boxes_of_32_and_asks_as_a_quota_of_40_does() {
    assert_eq!(boxes(500), Some((32, 10)));
    assert_eq!(types(500), types(40));
}

#[test]
fn a_quota_of_96_vcpus_covers_three_boxes_of_32() {
    assert_eq!(boxes(96), Some((32, 3)));
}

#[test]
fn a_running_box_of_a_type_no_longer_asked_for_still_uses_its_vcpus() {
    assert_eq!(free(128, ["c8g.24xlarge"]).unwrap(), 32);
    assert_eq!(free(128, ["c8g.16xlarge", "m8g.16xlarge"]).unwrap(), 0);
    assert_eq!(free(128, ["m8g.16xlarge", "c7g.12xlarge"]).unwrap(), 16);
    assert_eq!(free(64, ["c7g.8xlarge", "r8g.8xlarge"]).unwrap(), 0);
}
