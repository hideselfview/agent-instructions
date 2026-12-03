use super::*;

fn measure(text: &str, far: bool) -> Measure {
    Measure {
        text: text.to_string(),
        far,
    }
}

fn outcomes() -> Outcomes {
    Outcomes::new(
        vec![
            Section {
                title: "bae".to_string(),
                measures: vec![
                    measure("landed per day: 3", false),
                    measure("    side-3: no write for 3h00m; usual gap 12m", true),
                ],
            },
            Section {
                title: "app lanes".to_string(),
                measures: vec![measure("bae mac: 13 builds waiting; usual 1", true)],
            },
        ],
        vec!["m1: 4.0 of 10 cores in use".to_string()],
    )
}

#[test]
fn the_far_measures_come_first_with_their_section_and_each_section_follows() {
    assert_eq!(
        outcomes().lines(),
        [
            "far from usual:",
            "    bae: side-3: no write for 3h00m; usual gap 12m",
            "    app lanes: bae mac: 13 builds waiting; usual 1",
            "bae:",
            "    landed per day: 3",
            "        side-3: no write for 3h00m; usual gap 12m",
            "app lanes:",
            "    bae mac: 13 builds waiting; usual 1",
            "hosts:",
            "    m1: 4.0 of 10 cores in use",
        ]
    );
}

#[test]
fn nothing_far_says_so() {
    let quiet = Outcomes::new(Vec::new(), Vec::new());
    assert_eq!(quiet.lines(), ["far from usual: nothing"]);
}
