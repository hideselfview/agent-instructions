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
    assert_eq!(types(16), ["c8g.4xlarge", "c7g.4xlarge",]);
}

#[test]
fn a_quota_of_40_vcpus_covers_one_box_of_32() {
    assert_eq!(boxes(40), Some((32, 1)));
    assert_eq!(
        types(40),
        ["c8g.8xlarge", "c7g.8xlarge", "c8g.4xlarge", "c7g.4xlarge",]
    );
}

#[test]
fn a_quota_of_64_vcpus_covers_one_box_of_64() {
    assert_eq!(boxes(64), Some((64, 1)));
    assert_eq!(
        types(64),
        [
            "c8g.16xlarge",
            "c7g.16xlarge",
            "c8g.12xlarge",
            "c7g.12xlarge",
            "c8g.8xlarge",
            "c7g.8xlarge",
            "c8g.4xlarge",
            "c7g.4xlarge",
        ]
    );
}

#[test]
fn a_quota_of_96_vcpus_covers_one_box_of_96() {
    assert_eq!(boxes(96), Some((96, 1)));
    assert_eq!(
        types(96),
        [
            "c8g.24xlarge",
            "c8g.16xlarge",
            "c7g.16xlarge",
            "c8g.12xlarge",
            "c7g.12xlarge",
            "c8g.8xlarge",
            "c7g.8xlarge",
            "c8g.4xlarge",
            "c7g.4xlarge",
        ]
    );
}

#[test]
fn a_quota_of_500_vcpus_covers_five_boxes_of_96() {
    assert_eq!(boxes(500), Some((96, 5)));
    assert_eq!(
        types(500),
        [
            "c8g.24xlarge",
            "c8g.16xlarge",
            "c7g.16xlarge",
            "c8g.12xlarge",
            "c7g.12xlarge",
            "c8g.8xlarge",
            "c7g.8xlarge",
            "c8g.4xlarge",
            "c7g.4xlarge",
        ]
    );
}
