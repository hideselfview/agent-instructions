use super::*;
use crate::testing::Scratch;

#[test]
fn install_writes_the_script_to_gradles_init_folder_and_replaces_an_older_copy() {
    let scratch = Scratch::new("gradle-tokens");
    install(&scratch.dir).unwrap();
    let file = path(&scratch.dir);
    assert_eq!(
        file,
        scratch
            .dir
            .join(".gradle/init.d/builds-tokens.init.gradle.kts")
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), SCRIPT);
    std::fs::write(&file, "old").unwrap();
    install(&scratch.dir).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), SCRIPT);
}

#[test]
fn the_script_takes_tokens_only_from_the_jobs_pipe_and_skips_tasks_that_do_no_work() {
    assert!(SCRIPT.contains("System.getenv(\"BUILDS_TOKENS\")"));
    assert!(SCRIPT.contains("if (ownActions == 0) return"));
}
