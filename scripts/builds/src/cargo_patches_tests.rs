use super::*;
use std::path::PathBuf;

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| word.to_string()).collect()
}

const PATCH: &str =
    "patch.\"https://github.com/bae-fm/coven\".coven-schema.path=\"/c/crates/coven-schema\"";

#[test]
fn a_run_gives_its_patch_settings_and_no_other_setting() {
    let given = args(&[
        "check",
        "--config",
        PATCH,
        "--config",
        "build.jobs=2",
        &format!("--config= {PATCH}"),
        "--",
        "--config",
        PATCH,
    ]);
    assert_eq!(
        of_args(&given),
        [PATCH.to_string(), format!(" {PATCH}")],
        "the settings before `--`, each under patch."
    );
    assert_eq!(of_args(&args(&["check", "--config"])), Vec::<String>::new());
}

#[test]
fn a_run_in_the_checkout_takes_the_patches_and_a_run_elsewhere_takes_none() {
    let top = PathBuf::from("/w/bae");
    let patches = vec![PATCH.to_string(), "patch.x.y.path=\"/z\"".to_string()];
    let (name, value) = variable(&top, &patches).unwrap().unwrap();
    assert_eq!(name, VARIABLE);
    assert_eq!(inherited(&value, &top), patches);
    assert_eq!(
        inherited(&value, Path::new("/w/coven")),
        Vec::<String>::new()
    );
    assert_eq!(variable(&top, &[]).unwrap(), None, "a run with no patches");
    let error = variable(&top, &["patch.a\nb".to_string()])
        .unwrap_err()
        .text();
    assert!(error.contains("line break"), "{error}");
}

#[test]
fn the_patches_go_before_the_programs_own_arguments() {
    let patches = [PATCH.to_string()];
    assert_eq!(
        with(&args(&["run", "--bin", "x", "--", "a"]), &patches),
        args(&["run", "--bin", "x", "--config", PATCH, "--", "a"])
    );
    assert_eq!(
        with(&args(&["build", "-p", "x"]), &patches),
        args(&["build", "-p", "x", "--config", PATCH])
    );
}
