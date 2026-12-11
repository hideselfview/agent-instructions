use super::*;
use crate::lists::Stamp;
use crate::lists::fixtures::{NOON, stamp};
use crate::lists::store::Store;
use crate::shots_declared::ShotNames;

fn take(commit: &str, prefix: &str, passed: bool) -> Take {
    Take {
        branch: "work".to_string(),
        commit: commit.to_string(),
        prefix: prefix.to_string(),
        passed,
    }
}

fn drop_of(prefix: &str) -> Drop {
    Drop {
        prefix: prefix.to_string(),
        by: "agent-1".to_string(),
        why: "the board changed".to_string(),
    }
}

fn declared_names() -> ShotNames {
    std::rc::Rc::new(
        [
            "mac.nowplaying.empty",
            "mac.nowplaying.full",
            "mac.seek.knob",
        ]
        .map(str::to_string)
        .into(),
    )
}

/// What <takes> and <drops> cover of a landing that edits the board of
/// mac.seek.knob, where every take's commit but `other` stands for the
/// branch's.
fn cover(takes: &[Take], drops: &[Drop]) -> Coverage {
    coverage(
        &[(Lane::MAC, "mac.seek.knob".to_string())],
        takes,
        drops,
        &mut |commit| Ok(commit != "other"),
        &mut |_| Ok(declared_names()),
    )
    .unwrap()
}

#[test]
fn a_board_edit_needs_a_passing_take_of_its_board() {
    assert_eq!(cover(&[], &[]).missing, ["mac.seek.knob"]);
    assert_eq!(
        cover(&[take("built", "mac.seek.knob", false)], &[]).missing,
        ["mac.seek.knob"]
    );
    assert_eq!(
        cover(&[take("other", "mac.seek.knob", true)], &[]).missing,
        ["mac.seek.knob"]
    );
    let found = cover(&[take("built", "mac.seek.", true)], &[]);
    assert!(found.missing.is_empty());
    assert_eq!(found.covering, [take("built", "mac.seek.", true)]);
}

#[test]
fn a_take_that_ran_again_covers_once() {
    let takes = [
        take("built", "mac.seek.", true),
        take("built", "mac.nowplaying.", true),
        take("built", "mac.seek.", true),
    ];
    assert_eq!(cover(&takes, &[]).covering, takes[..2]);
}

#[test]
fn every_prefix_a_take_ran_is_required_until_it_is_dropped() {
    let takes = [
        take("built", "mac.nowplaying.", false),
        take("built", "mac.seek.", true),
    ];
    assert_eq!(cover(&takes, &[]).missing, ["mac.nowplaying."]);
    let found = cover(&takes, &[drop_of("mac.nowplaying.")]);
    assert!(found.missing.is_empty());
    assert_eq!(found.dropped, [drop_of("mac.nowplaying.")]);
}

#[test]
fn a_board_s_own_shots_cannot_be_dropped() {
    let found = cover(
        &[take("built", "mac.seek.knob", false)],
        &[drop_of("mac.seek.knob")],
    );
    assert_eq!(found.missing, ["mac.seek.knob"]);
    assert!(found.dropped.is_empty());
}

#[test]
fn passing_takes_of_several_runs_cover_one_prefix_shot_by_shot() {
    let mut takes = vec![
        take("built", "mac.nowplaying.", false),
        take("built", "mac.nowplaying.empty", true),
        take("built", "mac.seek.", true),
    ];
    assert_eq!(cover(&takes, &[]).missing, ["mac.nowplaying."]);
    takes.push(take("built", "mac.nowplaying.full", true));
    assert!(cover(&takes, &[]).missing.is_empty());
}

#[test]
fn a_take_of_another_app_s_prefix_is_not_required_of_a_mac_board_edit() {
    let takes = [
        take("built", "android.seek.", false),
        take("built", "mac.seek.", true),
    ];
    assert!(cover(&takes, &[]).missing.is_empty());
}

#[test]
fn a_dropped_prefix_is_printed_with_who_dropped_it_and_why() {
    assert_eq!(
        dropped_lines(&[drop_of("mac.seek.")]),
        [
            "shots dropped: the shots prefix mac.seek. needs no take before the landing; agent-1 recorded why: the board changed"
        ]
    );
}

#[test]
fn land_prints_the_pairs_the_base_never_rendered() {
    let findings = "FAIL x\nbuilds shots: 2 pair(s) the base never rendered, with 3 finding(s) that fail nothing: mac.a.b, mac.a.c\nbuilds shots: no pair fails the run\n";
    assert_eq!(
        unrendered_line("0123456789abcdef", "26B131-17C529", "mac.a.", findings).unwrap(),
        "shots the base never rendered: the shots run mac.a. of 0123456789ab, made in environment 26B131-17C529: builds shots: 2 pair(s) the base never rendered, with 3 finding(s) that fail nothing: mac.a.b, mac.a.c"
    );
    assert_eq!(
        unrendered_line(
            "abc",
            "26B131-17C529",
            "mac.a.",
            "builds shots: no pair fails the run\n"
        ),
        None
    );
}

#[test]
fn the_refusal_names_the_missing_prefixes_the_take_and_how_to_drop_one() {
    let missing = ["mac.nowplaying.".to_string(), "mac.seek.".to_string()];
    let said = refusal("bae", "fedcba9876543210", "work", &missing);
    assert!(
        said.contains("covers the shots prefixes mac.nowplaying., mac.seek."),
        "{said}"
    );
    assert!(
        said.contains("`builds shots take bae work mac.nowplaying. mac.seek.`"),
        "{said}"
    );
    assert!(
        said.contains("`builds shots take bae work --drop <prefix> --why TEXT`"),
        "{said}"
    );
}

/// The board the branch of `ShotsLanding` edits.
const BOARD: &str = "design/mocks/mac.seek.knob.dc.html";

/// A project <name> that holds the repo bae, whose boards are
/// design/mocks/*.dc.html.
fn store_with_boards(places: &Places, name: &str) -> Store {
    let store = Store::named(places, name).unwrap();
    let new = crate::lists::project::NewProject {
        name: name.into(),
        canvas: true,
        repos: vec!["bae".into()],
        places: [(
            "bae".to_string(),
            vec!["design/mocks/*.dc.html".to_string()],
        )]
        .into(),
        sources: Default::default(),
        specs: Default::default(),
    };
    store
        .create(&new, &stamp(NOON), &format!("lists init {name}"))
        .unwrap();
    store
}

/// A branch that edits the board of the scene mac.seek.knob.
struct ShotsLanding {
    scratch: crate::testing::Scratch,
    store: Store,
    dir: std::path::PathBuf,
    head: String,
    since: i64,
}

impl ShotsLanding {
    fn new(tag: &str) -> Self {
        let scratch = crate::testing::Scratch::new(tag);
        let dir = scratch.dir.join("bae");
        crate::testing::repo(&dir);
        std::fs::create_dir(dir.join("bae-macos")).unwrap();
        std::fs::write(dir.join(".shots"), "shots-declared mac bae-macos\n").unwrap();
        std::fs::write(
            dir.join("bae-macos/Shots.swift"),
            "let scenes = [\"mac.nowplaying.empty\", \"mac.nowplaying.full\", \"mac.seek.knob\"]\n",
        )
        .unwrap();
        crate::testing::git(&dir, &["add", ".shots", "bae-macos/Shots.swift"]);
        crate::testing::git(&dir, &["commit", "-q", "-m", "base"]);
        crate::testing::git(&dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        crate::testing::git(&dir, &["checkout", "-q", "-b", "work"]);
        std::fs::create_dir_all(dir.join("design/mocks")).unwrap();
        std::fs::write(dir.join(BOARD), "<html></html>\n").unwrap();
        crate::testing::git(&dir, &["add", BOARD]);
        crate::testing::git(&dir, &["commit", "-q", "-m", "change"]);
        let head = crate::testing::git_out(&dir, &["rev-parse", "HEAD"]);
        let since = crate::testing::git_out(&dir, &["log", "-1", "--format=%at"])
            .parse()
            .unwrap();
        let store = store_with_boards(&scratch.places(), "demo");
        Self {
            scratch,
            store,
            dir,
            head,
            since,
        }
    }

    fn stamp_after(&self, seconds: i64) -> Stamp {
        stamp(self.since + seconds)
    }

    /// Records in <store> a take of the branch's commit.
    fn record_take(&self, store: &Store, at: i64, prefix: &str, passed: bool) {
        let stamp = self.stamp_after(at);
        let take = take(&self.head, prefix, passed);
        store
            .write(&stamp, "shots take", |db| {
                crate::shots_records::record_take(db, "bae", &take, &stamp)
            })
            .unwrap();
    }

    /// The landing's check: Ok with what land prints, or Err with the
    /// refusal.
    fn check(&self) -> std::result::Result<Vec<String>, String> {
        landing(&self.scratch.places(), &self.dir, &self.head, "work", &[]).unwrap()
    }
}

#[test]
fn a_landing_of_a_board_edit_reads_the_takes_the_store_records() {
    let landing = ShotsLanding::new("shots-landing-takes");
    let said = landing.check().unwrap_err();
    assert!(said.contains("mac.seek.knob"), "{said}");
    landing.record_take(&landing.store, 1, "mac.seek.", true);
    let lines = landing.check().unwrap();
    assert!(lines[0].contains("is no longer cached"), "{lines:?}");
}

/// In a repo two projects hold, land requires the prefix a take recorded in
/// one store ran, counts a passing take of the other, and honors a drop in
/// either.
#[test]
fn a_two_project_repos_landing_reads_the_takes_and_drops_of_both_stores() {
    let landing = ShotsLanding::new("shots-landing-two-projects");
    let second = store_with_boards(&landing.scratch.places(), "second");
    landing.record_take(&landing.store, 1, "mac.nowplaying.", false);
    landing.record_take(&second, 2, "mac.seek.", true);
    assert!(landing.check().is_err());
    let stamp = landing.stamp_after(3);
    second
        .write(&stamp, "drop shots", |db| {
            crate::shots_drop::record_drop(
                db,
                ("bae", "work"),
                ("mac", "mac.nowplaying."),
                "the board moved",
                &stamp,
            )
        })
        .unwrap();
    let lines = landing.check().unwrap();
    assert!(lines[0].starts_with(DROPPED), "{lines:?}");
}

#[test]
fn a_branch_that_edits_no_board_needs_no_take() {
    let landing = ShotsLanding::new("shots-landing-no-board");
    let base = crate::testing::git_out(&landing.dir, &["rev-parse", "origin/main"]);
    crate::testing::git(&landing.dir, &["checkout", "-q", "-B", "work", &base]);
    std::fs::write(landing.dir.join("bae-macos/App.swift"), "let app = 1\n").unwrap();
    crate::testing::git(&landing.dir, &["add", "bae-macos/App.swift"]);
    crate::testing::git(&landing.dir, &["commit", "-q", "-m", "app"]);
    let head = crate::testing::git_out(&landing.dir, &["rev-parse", "HEAD"]);
    let lines =
        super::landing(&landing.scratch.places(), &landing.dir, &head, "work", &[]).unwrap();
    assert_eq!(lines, Ok(Vec::new()));
}

/// builds takes no web shots, so a web app has no shots test, and a landing
/// that edits a web board asks for no take.
#[test]
fn a_web_board_edit_needs_no_take() {
    let landing = ShotsLanding::new("shots-landing-web");
    let dir = &landing.dir;
    std::fs::write(dir.join(".shots"), "shots-declared web web-shots\n").unwrap();
    std::fs::create_dir(dir.join("web-shots")).unwrap();
    std::fs::write(dir.join("web-shots/web.demo.page.json"), "{}\n").unwrap();
    std::fs::write(
        dir.join("design/mocks/web.demo.page.dc.html"),
        "<html></html>\n",
    )
    .unwrap();
    crate::testing::git(dir, &["rm", "-q", BOARD]);
    crate::testing::git(dir, &["add", ".shots", "web-shots", "design/mocks"]);
    crate::testing::git(dir, &["commit", "-q", "-m", "web"]);
    let head = crate::testing::git_out(dir, &["rev-parse", "HEAD"]);
    assert_eq!(
        super::landing(&landing.scratch.places(), dir, &head, "work", &[]).unwrap(),
        Ok(Vec::new())
    );
}
