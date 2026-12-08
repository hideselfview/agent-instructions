use super::*;

/// The shots checker reads the run of a merge base that did not build as a
/// report whose every scene its capture failed: `builds shots recheck`, which
/// parses each failed scene's platform, accepts it.
#[test]
fn the_checker_reads_the_run_of_a_merge_base_that_did_not_build() {
    let scratch = crate::testing::Scratch::new("unbuilt-base-run");
    let places = scratch.places();
    for platform in Platform::ALL {
        let runs = UnbuiltRuns::new(&places).unwrap();
        let scene = format!("{}.a.one", platform.word());
        let file = runs
            .write(
                &format!("{}.a.", platform.word()),
                crate::shots_program::versions(platform),
                &"b".repeat(40),
                platform,
                std::slice::from_ref(&scene),
                "the merge base did not build",
            )
            .unwrap();
        let checker = shots::Checker {
            versions: &crate::shots_program::CHECKER,
            folders: &crate::shots_program::folders(&places),
        };
        let report = file.parent().unwrap().display().to_string();
        assert!(
            shots::main(
                &checker,
                &["recheck".to_string(), "--report".to_string(), report]
            ),
            "the checker refused the run of {platform:?}"
        );
        let folder = file.parent().unwrap().parent().unwrap().to_path_buf();
        drop(runs);
        assert!(!folder.exists(), "the folder goes when the runs drop");
    }
}
