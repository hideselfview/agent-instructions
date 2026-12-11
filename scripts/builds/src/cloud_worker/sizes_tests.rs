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
    assert_eq!(types(16), ["c8g.4xlarge", "c7g.4xlarge"]);
}

#[test]
fn a_quota_of_40_vcpus_covers_one_box_of_32_and_asks_for_c7g_first() {
    assert_eq!(boxes(40), Some((32, 1)));
    assert_eq!(
        types(40),
        ["c7g.8xlarge", "c8g.8xlarge", "c8g.4xlarge", "c7g.4xlarge"]
    );
}

#[test]
fn a_quota_of_64_vcpus_covers_one_box_of_64_and_asks_for_m_r_then_c7g_first() {
    assert_eq!(boxes(64), Some((64, 1)));
    assert_eq!(
        types(64),
        [
            "m8g.16xlarge",
            "m7g.16xlarge",
            "r8g.16xlarge",
            "c7g.16xlarge",
            "c8g.12xlarge",
            "c7g.12xlarge",
            "c7g.8xlarge",
            "c8g.8xlarge",
            "c8g.4xlarge",
            "c7g.4xlarge",
        ]
    );
}

#[test]
fn a_quota_of_500_vcpus_covers_seven_boxes_of_64_and_asks_as_a_quota_of_64_does() {
    assert_eq!(boxes(500), Some((64, 7)));
    assert_eq!(types(500), types(64));
}

#[test]
fn a_running_box_of_a_type_no_longer_asked_for_still_uses_its_vcpus() {
    assert_eq!(free(128, ["c8g.24xlarge"]).unwrap(), 32);
    assert_eq!(free(128, ["c8g.16xlarge", "m8g.16xlarge"]).unwrap(), 0);
}
