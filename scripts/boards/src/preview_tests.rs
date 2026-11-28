use super::*;
use crate::testing::{Scratch, commit, git, repo};

/// A repo with components `Row` (a card 120 high in the group "Lists and
/// rows" of the section macOS), `Tall` (a card 300 high whose first line
/// names no section and no group), `Bare` (a preview whose first line is no
/// `@dsCard` comment), `Mac-Row` (a preview in a folder whose name is no component
/// name) and `notes` (a folder with no preview).
fn components(scratch: &Scratch) -> std::path::PathBuf {
    let dir = scratch.dir.join("repo");
    repo(&dir);
    let folder = dir.join(COMPONENTS);
    for (name, text) in [
        (
            "Row",
            "<!-- @dsCard section=\"macOS\" group=\"Lists and rows\" height=120 -->\n<!doctype html>",
        ),
        ("Tall", "<!-- @dsCard height=300 -->\n<!doctype html>"),
        ("Bare", "<!doctype html>"),
        ("Mac-Row", "<!-- @dsCard height=90 -->\n<!doctype html>"),
    ] {
        std::fs::create_dir_all(folder.join(name)).unwrap();
        std::fs::write(folder.join(name).join("preview.html"), text).unwrap();
    }
    std::fs::create_dir_all(folder.join("notes")).unwrap();
    std::fs::write(folder.join("notes/README.md"), "no preview").unwrap();
    dir
}

#[test]
fn each_component_with_a_preview_has_a_card_of_its_height_at_a_folder_and_a_commit() {
    let scratch = Scratch::new("preview-cards");
    let dir = components(&scratch);
    let at = commit(&dir);
    let cache = scratch.dir.join("cache");
    for from in [
        Source::Dir(&dir),
        Source::Commit {
            repo: &dir,
            rev: &at,
        },
    ] {
        let cards = cards(&from, &cache).unwrap();
        assert_eq!(
            cards,
            [
                Card {
                    name: "Bare".into(),
                    line: Err("The first line of design/system/components/Bare/preview.html is no @dsCard comment, as <!-- @dsCard section=\"S\" group=\"G\" height=N --> is.".into()),
                },
                Card {
                    name: "Mac-Row".into(),
                    line: Err("design/system/components/Mac-Row holds a preview.html, and its folder's name is no component name: a component's name is letters and digits.".into()),
                },
                Card {
                    name: "Row".into(),
                    line: Ok(CardLine {
                        height: Ok(120),
                        group: Some(GroupName {
                            section: "macOS".into(),
                            group: "Lists and rows".into(),
                        }),
                    }),
                },
                Card {
                    name: "Tall".into(),
                    line: Ok(CardLine {
                        height: Ok(300),
                        group: None,
                    }),
                },
            ]
        );
    }
    let empty = git(&dir, &["rev-list", "--max-parents=0", "HEAD"]);
    let none = cards(
        &Source::Commit {
            repo: &dir,
            rev: &empty,
        },
        &cache,
    )
    .unwrap();
    assert!(none.is_empty(), "a commit with no components has no cards");
}

#[test]
fn the_loads_go_right_after_the_head_tag_and_a_page_with_no_head_has_none() {
    assert_eq!(
        with_loads(
            "<html><header></header><HEAD lang=\"en\"><title>x</title></head>",
            "<script></script>"
        )
        .unwrap(),
        "<html><header></header><HEAD lang=\"en\"><script></script><title>x</title></head>"
    );
    assert_eq!(with_loads("<body><header></header></body>", "<x>"), None);
}

#[test]
fn a_card_reads_each_attribute_of_the_dscard_comment_and_says_why_another_line_is_none() {
    let form = r#"<!-- @dsCard section="S" group="G" height=N -->"#;
    assert_eq!(
        card_line(r#"<!-- @dsCard section="Shared" group="Buttons and choices" height=40 -->"#),
        Ok(CardLine {
            height: Ok(40),
            group: Some(GroupName {
                section: "Shared".into(),
                group: "Buttons and choices".into(),
            }),
        })
    );
    assert_eq!(
        card_line("<!-- @dsCard -->"),
        Ok(CardLine {
            height: Err("gives its card no height, as <!-- @dsCard height=N --> does".into()),
            group: None,
        })
    );
    assert_eq!(
        card_line("<!-- @dsCard height=tall -->"),
        Ok(CardLine {
            height: Err("gives its card the height tall, which is no whole number".into()),
            group: None,
        })
    );
    for (line, why) in [
        (
            "<!-- card height=40 -->".to_string(),
            format!("is no @dsCard comment, as {form} is"),
        ),
        (
            r#"<!-- @dsCard group="G" height=40"#.to_string(),
            "opens an @dsCard comment and does not close it with -->".to_string(),
        ),
        (
            r#"<!-- @dsCard group="Open height=40 -->"#.to_string(),
            "opens the quoted value of group and does not close it".to_string(),
        ),
        (
            "<!-- @dsCard tall height=40 -->".to_string(),
            format!("gives tall with no value, as {form} gives each"),
        ),
        (
            "<!-- @dsCard =40 -->".to_string(),
            format!("gives =40 with no value, as {form} gives each"),
        ),
        (
            r#"<!-- @dsCard section="macOS" height=40 -->"#.to_string(),
            format!("gives section=\"macOS\" and no group, as {form} does"),
        ),
        (
            r#"<!-- @dsCard group="Rows" height=40 -->"#.to_string(),
            format!("gives group=\"Rows\" and no section, as {form} does"),
        ),
    ] {
        assert_eq!(card_line(&line), Err(why), "{line}");
    }
}

/// A repo whose components `Row`, `Box`, `Tip`, `Key`, `Pad`, `Odd` and
/// `Stray` have previews, and whose groups.json lists the sections Shared
/// and macOS, each with a group Buttons. Shared lists `Box` in its Buttons
/// and `Row` and `Tip` in subgroups of its Rows, `Row` twice, a `Gone` that
/// has no preview, an empty subgroup and Rows twice. macOS lists `Key` and
/// `Odd` in its Buttons and `Pad` in a group Pads. `Odd`'s first line names
/// Shared's Buttons and `Pad`'s names no group. Pads also lists `Mac-Pad`,
/// whose folder's name is no component name, so the reader reads no line
/// of it. groups.json lists macOS a second time with no groups, and leaves
/// out `Stray`.
#[test]
fn contents_puts_each_card_in_its_listed_section_and_group_and_names_each_disagreement() {
    let scratch = Scratch::new("preview-contents");
    let dir = scratch.dir.join("repo");
    repo(&dir);
    for (name, section, group) in [
        ("Row", "Shared", "Rows"),
        ("Box", "Shared", "Buttons"),
        ("Tip", "Shared", "Rows"),
        ("Key", "macOS", "Buttons"),
        ("Odd", "Shared", "Buttons"),
        ("Stray", "Shared", "Rows"),
    ] {
        let folder = dir.join(COMPONENTS).join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("preview.html"),
            format!("<!-- @dsCard section=\"{section}\" group=\"{group}\" height=50 -->\n<!doctype html>"),
        )
        .unwrap();
    }
    for name in ["Pad", "Mac-Pad"] {
        std::fs::create_dir_all(dir.join(COMPONENTS).join(name)).unwrap();
        std::fs::write(
            dir.join(preview_path(name)),
            "<!-- @dsCard height=50 -->\n<!doctype html>",
        )
        .unwrap();
    }
    let cache = scratch.dir.join("cache");
    let error = contents(&Source::Dir(&dir), &cache).unwrap_err().text();
    assert!(
        error.contains("design/system/groups.json is not there"),
        "{error}"
    );
    std::fs::write(
        dir.join(GROUPS),
        serde_json::json!([
            { "name": "Shared", "about": "What every platform shares.", "groups": [
                { "name": "Buttons", "about": "What holds rows.", "components": ["Box"] },
                { "name": "Rows", "about": "The rows.", "subgroups": [
                    { "name": "Plain", "about": "Plain rows.", "components": ["Row", "Gone"] },
                    { "name": "Tips", "about": "Rows with a tip.", "components": ["Tip", "Row"] },
                    { "name": "Empty", "about": "Nothing.", "components": [] },
                ] },
                { "name": "Rows", "about": "The rows again.", "components": [] },
            ] },
            { "name": "macOS", "about": "The Mac's own.", "groups": [
                { "name": "Buttons", "about": "The Mac's buttons.", "components": ["Key", "Odd"] },
                { "name": "Pads", "about": "The Mac's pads.", "components": ["Pad", "Mac-Pad"] },
            ] },
            { "name": "macOS", "about": "The Mac again.", "groups": [] },
        ])
        .to_string(),
    )
    .unwrap();
    let card = |name: &str, section: &str, group: &str| Card {
        name: name.into(),
        line: Ok(CardLine {
            height: Ok(50),
            group: Some(GroupName {
                section: section.into(),
                group: group.into(),
            }),
        }),
    };
    let found = contents(&Source::Dir(&dir), &cache).unwrap();
    assert_eq!(
        found,
        Contents {
            sections: vec![
                Section {
                    name: "Shared".into(),
                    about: "What every platform shares.".into(),
                    groups: vec![
                        Group {
                            name: "Buttons".into(),
                            about: "What holds rows.".into(),
                            cards: vec![card("Box", "Shared", "Buttons")],
                            subgroups: vec![],
                        },
                        Group {
                            name: "Rows".into(),
                            about: "The rows.".into(),
                            cards: vec![],
                            subgroups: vec![
                                Subgroup {
                                    name: "Plain".into(),
                                    about: "Plain rows.".into(),
                                    cards: vec![card("Row", "Shared", "Rows")],
                                },
                                Subgroup {
                                    name: "Tips".into(),
                                    about: "Rows with a tip.".into(),
                                    cards: vec![card("Tip", "Shared", "Rows")],
                                },
                                Subgroup {
                                    name: "Empty".into(),
                                    about: "Nothing.".into(),
                                    cards: vec![],
                                },
                            ],
                        },
                        Group {
                            name: "Rows".into(),
                            about: "The rows again.".into(),
                            cards: vec![],
                            subgroups: vec![],
                        },
                    ],
                },
                Section {
                    name: "macOS".into(),
                    about: "The Mac's own.".into(),
                    groups: vec![
                        Group {
                            name: "Buttons".into(),
                            about: "The Mac's buttons.".into(),
                            cards: vec![
                                card("Key", "macOS", "Buttons"),
                                card("Odd", "Shared", "Buttons"),
                            ],
                            subgroups: vec![],
                        },
                        Group {
                            name: "Pads".into(),
                            about: "The Mac's pads.".into(),
                            cards: vec![
                                Card {
                                    name: "Pad".into(),
                                    line: Ok(CardLine {
                                        height: Ok(50),
                                        group: None,
                                    }),
                                },
                                Card {
                                    name: "Mac-Pad".into(),
                                    line: Err("design/system/components/Mac-Pad holds a preview.html, and its folder's name is no component name: a component's name is letters and digits.".into()),
                                },
                            ],
                            subgroups: vec![],
                        },
                    ],
                },
                Section {
                    name: "macOS".into(),
                    about: "The Mac again.".into(),
                    groups: vec![],
                },
            ],
            problems: vec![
                "design/system/groups.json lists Gone in the subgroup Plain of the group Rows of the section Shared, and no folder of design/system/components holds a preview of that name.".into(),
                "design/system/groups.json lists Row in the subgroup Plain of the group Rows of the section Shared and again in the subgroup Tips of the group Rows of the section Shared.".into(),
                "design/system/groups.json lists no components in the subgroup Empty of the group Rows of the section Shared.".into(),
                "design/system/groups.json lists the group Rows twice in the section Shared.".into(),
                "design/system/groups.json lists no components in the group Rows of the section Shared.".into(),
                "The first line of design/system/components/Odd/preview.html gives section=\"Shared\" group=\"Buttons\", and design/system/groups.json lists Odd in the group Buttons of the section macOS.".into(),
                "The first line of design/system/components/Pad/preview.html gives no section and group, and design/system/groups.json lists Pad in the group Pads of the section macOS.".into(),
                "design/system/groups.json lists the section macOS twice.".into(),
                "design/system/groups.json lists no groups in the section macOS.".into(),
                "design/system/groups.json lists no group for Stray.".into(),
            ],
        }
    );
    std::fs::write(
        dir.join(GROUPS),
        serde_json::json!([
            { "name": "Rows", "about": "The rows.", "components": ["Row"] },
        ])
        .to_string(),
    )
    .unwrap();
    let error = contents(&Source::Dir(&dir), &cache).unwrap_err().text();
    assert!(error.contains("unknown field `components`"), "{error}");
    std::fs::remove_dir_all(dir.join(COMPONENTS)).unwrap();
    let none = contents(&Source::Dir(&dir), &cache).unwrap();
    assert!(none.sections.is_empty() && none.problems.is_empty());
}

#[test]
fn the_preview_folders_are_the_folders_that_hold_a_preview_whatever_their_name() {
    let scratch = Scratch::new("preview-folders");
    let dir = components(&scratch);
    std::fs::write(dir.join(COMPONENTS).join("index.d.ts"), "").unwrap();
    assert_eq!(
        preview_folders(&dir).unwrap(),
        ["Bare", "Mac-Row", "Row", "Tall"]
    );
    assert!(
        preview_folders(&scratch.dir.join("none"))
            .unwrap()
            .is_empty()
    );
}
