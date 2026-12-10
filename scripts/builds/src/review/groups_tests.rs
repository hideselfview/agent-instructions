use super::*;
use crate::review::rules;

/// The checkout this file is in: builds sits in scripts/builds.
fn checkout() -> std::path::PathBuf {
    Path::new(&std::env::var("CARGO_MANIFEST_DIR").expect("the test run sets it"))
        .join("../..")
        .canonicalize()
        .expect("the checkout resolves")
}

fn rule(slug: &str, paths: &str, dir: &str) -> Rule {
    let mut rule = Rule::parse(slug, &format!("---\npaths:\n  - '{paths}'\n---\nbody\n"));
    rule.path = format!("rules/{dir}/{slug}.md");
    rule.group_dir = Some(dir.to_string());
    rule
}

fn group(dir: &str, extra: &str, rules: &[&str]) -> Group {
    Group::parse(
        dir,
        &format!("name = \"{dir}\"\nquestion = \"q\"\n{extra}"),
        rules.iter().map(|s| s.to_string()).collect(),
    )
    .unwrap()
}

fn groups(groups: Vec<Group>) -> Groups {
    Groups { groups }
}

#[test]
fn every_rule_of_the_checkout_is_in_a_group_folder() {
    let root = checkout();
    let groups = Groups::load(&root).unwrap();
    let rules = rules::load(&root, None).unwrap();
    assert!(!rules.is_empty());
    assert_eq!(groups.faults(&rules), Vec::<String>::new());
}

#[test]
fn a_group_uses_the_high_tier_unless_it_names_another_tier() {
    assert_eq!(group("a", "", &["x"]).model.to_string(), "high");
    assert_eq!(
        group("a", "tier = \"medium\"\n", &["x"]).model.to_string(),
        "medium"
    );
}

#[test]
fn faults_name_a_rule_outside_a_group_folder_and_an_empty_group() {
    let g = groups(vec![group("a", "", &["one"]), group("b", "", &[])]);
    let mut loose = rule("loose", "**", "a");
    loose.group_dir = None;
    let rules = vec![
        rule("one", "**", "a"),
        rule("three", "**", "nogroup"),
        loose,
    ];
    let faults = g.faults(&rules);
    assert!(
        faults
            .iter()
            .any(|f| f.contains("three (rules/nogroup/three.md) is in no group")),
        "{faults:?}"
    );
    assert!(faults.iter().any(|f| f.contains("loose")));
    assert!(faults.iter().any(|f| f.contains("group b has no rule")));
}

#[test]
fn a_group_runs_when_one_of_its_rules_covers_a_changed_path() {
    let g = groups(vec![
        group("swift", "", &["s1", "s2", "not-in-this-project"]),
        group("rust", "", &["r1"]),
    ]);
    let rules = vec![
        rule("s1", "**/*.swift", "swift"),
        rule("s2", "**/*.kt", "swift"),
        rule("r1", "**/*.rs", "rust"),
    ];
    let picked = g.pick(
        &rules,
        &Changed::in_code(["bae-macos/A.swift".to_string()].to_vec()),
        &Globs::default(),
    );
    assert_eq!(picked.len(), 1);
    assert_eq!(picked[0].0.name, "swift");
    let slugs: Vec<&str> = picked[0].1.iter().map(|r| r.slug.as_str()).collect();
    assert_eq!(slugs, ["s1", "s2"]);
    assert!(
        g.pick(
            &rules,
            &Changed::in_code(["README.md".to_string()].to_vec()),
            &Globs::default()
        )
        .is_empty()
    );
}

#[test]
fn a_rule_marked_review_false_never_runs_its_group() {
    let g = groups(vec![group("g", "", &["x"])]);
    let rules = vec![Rule::parse(
        "x",
        "---\npaths: ['**']\nreview: false\n---\nb\n",
    )];
    assert!(
        g.pick(
            &rules,
            &Changed::in_code(["a".to_string()].to_vec()),
            &Globs::default()
        )
        .is_empty()
    );
}

#[test]
fn a_group_that_lists_sites_says_what_a_site_is() {
    let g = groups(vec![group("g", "enumerate = true\n", &["a", "b"])]);
    let rules = vec![rule("a", "**", "g"), rule("b", "**", "g")];
    assert!(
        g.faults(&rules)
            .iter()
            .any(|f| f.contains("lists sites, so it says what a site is"))
    );
}

#[test]
fn groups_load_from_their_folders_with_the_rules_of_both_trees() {
    let scratch = crate::testing::Scratch::new("groups-load");
    let root = scratch.dir.join("ai");
    for dir in ["rules/g", "projects/p-rules/g", "projects/p-rules/other"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    std::fs::write(
        root.join("rules/g/group.toml"),
        "name = \"G\"\nquestion = \"q\"\n",
    )
    .unwrap();
    std::fs::write(root.join("rules/g/a.md"), "a\n").unwrap();
    std::fs::write(root.join("projects/p-rules/g/b.md"), "b\n").unwrap();
    std::fs::write(root.join("projects/p-rules/other/c.md"), "c\n").unwrap();
    let loaded = Groups::load(&root).unwrap();
    assert_eq!(loaded.groups.len(), 1);
    assert_eq!(loaded.groups[0].rules, ["a", "b"]);
    let every = rules::load(&root, None).unwrap();
    let faults = loaded.faults(&every);
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(faults[0].contains("c (projects/p-rules/other/c.md) is in no group"));
    std::fs::write(root.join("projects/p-rules/g/a.md"), "dup\n").unwrap();
    assert!(rules::load(&root, None).is_err());
}

/// The rules about wording are in a copy group, so a review of any change
/// asks none of them, and the copy review asks them. Localization judges
/// whether the catalogs hold every string, so a review asks it.
#[test]
fn a_review_of_the_checkout_runs_no_wording_rule() {
    let root = checkout();
    let groups = Groups::load(&root).unwrap();
    let rules = rules::load(&root, Some("bae")).unwrap();
    let wording = [
        "write-plain-literal-active-sentences",
        "ui-text-says-each-thing-once-in-gentle-plain-words",
        "no-dash-as-sentence-punctuation",
        "spell-bae-and-disc-id-one-way",
    ];
    let changed = vec![
        "bae-macos/bae/Views/Welcome.swift".to_string(),
        "spec/bae.md".to_string(),
        "bae-android/app/src/main/res/values/strings.xml".to_string(),
    ];
    let asked: Vec<&str> = groups
        .pick(
            &rules,
            &Changed::in_code(changed.clone()),
            &Globs::default(),
        )
        .into_iter()
        .flat_map(|(_, members)| members.into_iter().map(|rule| rule.slug.as_str()))
        .collect();
    assert!(
        asked.contains(&"localization-stays-in-sync-with-ui"),
        "{asked:?}"
    );
    for slug in wording {
        assert!(!asked.contains(&slug), "{slug}");
    }
    let copy: Vec<&str> = groups
        .pick_copy(
            &rules,
            &Changed::in_code(changed.clone()),
            &Globs::default(),
        )
        .into_iter()
        .flat_map(|(_, members)| members.into_iter().map(|rule| rule.slug.as_str()))
        .collect();
    for slug in wording {
        assert!(copy.contains(&slug), "{slug}: {copy:?}");
    }
}

/// A change to bae's boards and design system asks only the rules that judge
/// design files (decision #364): how a menu sizes and how a preview lays out
/// its rows, never how a shape changes or what code is needed.
#[test]
fn a_review_of_bae_design_files_asks_only_the_rules_that_judge_design_files() {
    let root = checkout();
    let groups = Groups::load(&root).unwrap();
    let rules = rules::load(&root, Some("bae")).unwrap();
    let design = Globs {
        places: vec![
            "design/mocks/*.html".into(),
            "design/mocks/canvas.json".into(),
            "design/system/components/*/".into(),
        ],
        sources: vec![
            "design/system/components/src/*".into(),
            "design/system/tokens.json".into(),
        ],
        spec: vec!["spec/bae.md".into()],
        ..Globs::default()
    };
    let changed = vec![
        "design/mocks/mac.album.dc.html".to_string(),
        "design/mocks/canvas.json".to_string(),
        "design/system/components/MacRow/preview.html".to_string(),
        "design/system/components/src/10-mac.js".to_string(),
    ];
    let asked: Vec<&Rule> = groups
        .pick(&rules, &Changed::in_code(changed.clone()), &design)
        .into_iter()
        .flat_map(|(_, members)| members)
        .collect();
    let slugs: Vec<&str> = asked.iter().map(|rule| rule.slug.as_str()).collect();
    for slug in [
        "menus-size-to-their-items",
        "component-previews-hold-their-content-still",
    ] {
        assert!(slugs.contains(&slug), "{slug}: {slugs:?}");
    }
    for slug in [
        "change-a-shape-in-one-commit-with-no-compatibility-code",
        "write-only-what-is-needed-today",
        "every-change-agrees-with-its-product-spec",
    ] {
        assert!(!slugs.contains(&slug), "{slug}: {slugs:?}");
    }
    assert!(asked.iter().all(|rule| rule.design), "{slugs:?}");
}

/// A change to a repo's capture files asks only the rules that judge capture
/// files (decision #397), never the rules about code.
#[test]
fn a_review_of_capture_files_asks_only_the_rules_that_judge_capture_files() {
    let root = checkout();
    let groups = Groups::load(&root).unwrap();
    let rules = rules::load(&root, Some("bae")).unwrap();
    let files = Globs {
        capture: vec!["bae-macos/bae/baeShots".into()],
        ..Globs::default()
    };
    let changed = vec!["bae-macos/bae/baeShots/Components/MacRow.swift".to_string()];
    let picked = groups.pick(&rules, &Changed::in_code(changed.clone()), &files);
    let asked: Vec<&Rule> = picked
        .iter()
        .flat_map(|(_, members)| members.iter().copied())
        .filter(|rule| rule.matches(&changed, &files))
        .collect();
    let slugs: Vec<&str> = asked.iter().map(|rule| rule.slug.as_str()).collect();
    assert!(
        slugs.contains(&"tests-capture-views-with-animation-off"),
        "{slugs:?}"
    );
    assert!(asked.iter().all(|rule| rule.capture), "{slugs:?}");
    // No group of code rules runs.
    assert!(!picked.iter().any(|(_, members)| {
        members
            .iter()
            .any(|rule| rule.slug == "write-only-what-is-needed-today")
    }),);
}

/// bae's translation files, which its project file names, go to no group of
/// a code review, and only to the text and copy rules of a copy review.
#[test]
fn a_change_to_bae_translation_files_asks_no_code_group() {
    let root = checkout();
    let material = crate::review::run::Material::load(&root, "bae").unwrap();
    let files = material.with_translations("bae", Globs::default());
    let changed = Changed::in_code(vec![
        "bae-macos/bae/bae/Localizable.xcstrings".to_string(),
        "BaeKit/Sources/BaeKit/Resources/Gallery.xcstrings".to_string(),
        "bae-bridge/loc/catalog.toml".to_string(),
        "bae-android/app/src/main/res/values-de/strings.xml".to_string(),
    ]);
    let code: Vec<&str> = material
        .groups
        .pick(&material.rules, &changed, &files)
        .into_iter()
        .map(|(group, _)| group.name.as_str())
        .collect();
    assert!(code.is_empty(), "{code:?}");
    let copy = material.groups.pick_copy(&material.rules, &changed, &files);
    assert!(!copy.is_empty());
    assert!(
        copy.iter()
            .all(|(group, members)| group.copy && members.iter().all(|rule| rule.translation)),
        "{:?}",
        copy.iter()
            .map(|(group, _)| &group.name)
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_rule_that_reads_translation_files_in_a_code_group_is_a_fault() {
    let root = checkout();
    let groups = Groups::load(&root).unwrap();
    let mut rules = rules::load(&root, None).unwrap();
    let code = rules
        .iter_mut()
        .find(|rule| rule.slug == "write-only-what-is-needed-today")
        .unwrap();
    code.translation = true;
    let faults = groups.faults(&rules);
    assert!(
        faults
            .iter()
            .any(|fault| fault.contains("write-only-what-is-needed-today")
                && fault.contains("translation: true")),
        "{faults:?}"
    );
}

#[test]
fn the_group_parser_rejects_an_unknown_tier() {
    let error = Group::parse(
        "a",
        "name = \"A\"\nquestion = \"Q\"\ntier = \"sonnet\"\n",
        vec![],
    )
    .unwrap_err();
    let message = error.text();
    assert!(message.contains("unknown variant"), "{message}");
}

/// A file a change changes only in comments runs only the groups whose rules
/// judge what a comment says, and a file changed in code runs every group
/// that covers it.
#[test]
fn a_file_changed_only_in_comments_runs_only_the_groups_that_judge_comments() {
    let g = groups(vec![
        group("code", "", &["c"]),
        group("said", "comments = \"judged\"\n", &["s"]),
        group("words", "comments = \"skipped\"\n", &["w"]),
    ]);
    let rules = vec![
        rule("c", "**/*.swift", "code"),
        rule("s", "**/*.swift", "said"),
        rule("w", "**/*.swift", "words"),
    ];
    let names = |changed: &Changed| -> Vec<String> {
        g.pick(&rules, changed, &Globs::default())
            .into_iter()
            .map(|(group, _)| group.name.clone())
            .collect()
    };
    let logo = ["bae-macos/Logo.swift".to_string()];
    assert_eq!(
        names(&Changed {
            paths: logo.to_vec(),
            only_comments: logo.to_vec(),
        }),
        ["said"]
    );
    assert_eq!(
        names(&Changed::in_code(logo.to_vec())),
        ["code", "said", "words"]
    );
}
