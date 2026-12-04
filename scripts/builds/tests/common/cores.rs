//! The `cores` lines of the test repos that the app build tests write.

/// <config>, a test repo's `.app-build`, with the `cores` line that each of
/// its `step`, `test` and `shots` lines needs, booking 1 core.
pub fn with_cores(config: &str) -> String {
    let mut cores = String::new();
    for line in config.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words[..] {
            ["step", _, name, ..] => cores += &format!("cores step {name} 1\n"),
            [kind @ ("test" | "shots"), lane, ..] => cores += &format!("cores {kind} {lane} 1\n"),
            _ => {}
        }
    }
    format!("{config}{cores}")
}
