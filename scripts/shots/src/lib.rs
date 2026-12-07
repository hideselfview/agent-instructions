//! The shots checker: checks an app's shots against its design boards.
//! builds runs it as `builds shots …` (`main`), in the builds program; it
//! reads the repo it runs in, its design files and the `shots-` lines of its
//! `.app-build` (settings.rs), and names no app.

mod backend;
mod before;
mod board_sizes;
mod capture;
mod capture_marks;
mod cli;
mod compare;
mod component_files;
mod declared;
mod design;
mod draws;
mod findings_file;
mod harness;
mod hex;
mod library;
mod lint;
mod lists;
mod log;
mod names;
mod pictures;
mod recheck;
mod render;
mod report;
mod settings;
mod shots;
mod states;
mod verify;
mod web_picture;

pub use crate::capture_marks::{CAPTURE_MARKS_DIR, CaptureMarkError, CaptureMarks};
use crate::cli::{Action, Cli, Selection};
pub use crate::declared::Declared;
pub use crate::library::{declared_scenes, preview_name_selector};
use crate::names::{App, Platform};
pub use crate::names::{ComponentName, Name, NameError, Prefix, ScreenName, selects};
pub use crate::pictures::app_picture_tree;
pub use crate::report::{board_picture, shot_picture};
use crate::settings::Settings;
pub use crate::web_picture::{
    SETTLE_LIMIT as WEB_SETTLE_LIMIT, WebPage, WebPicture, WebPictureError, picture as web_picture,
};
use clap::Parser;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The two versions of the checker that make a platform's runs. The capture
/// version is a hash of the files that draw a board and take that platform's
/// shots: a run's findings.json names it, so that a run compared again
/// (recheck.rs) keeps naming the version that made its pictures. The
/// comparison version is a hash of the files that compare a shot with its
/// board: a run's findings.json names it, and a run compares only with a run
/// of its own comparison version (before.rs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Versions {
    pub capture: String,
    pub comparison: String,
}

/// Every version of the checker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckerVersions {
    /// A hash of the files that draw a board, which keys the board pictures
    /// (design.rs).
    pub boards: String,
    /// Each platform's capture version.
    pub mac: String,
    pub ios: String,
    pub android: String,
    pub web: String,
    pub comparison: String,
}

impl CheckerVersions {
    /// The versions that make the runs of <platform>.
    pub fn of(&self, platform: Platform) -> Versions {
        Versions {
            capture: self.capture(platform).to_string(),
            comparison: self.comparison.clone(),
        }
    }

    fn capture(&self, platform: Platform) -> &str {
        match platform {
            Platform::Mac => &self.mac,
            Platform::Ios => &self.ios,
            Platform::Android => &self.android,
            Platform::Web => &self.web,
        }
    }

    /// The capture version a run's findings.json names, when the run's scenes
    /// are those of <platforms>: each platform's, joined by `+`.
    fn capture_of_run(&self, platforms: BTreeSet<Platform>) -> String {
        platforms
            .into_iter()
            .map(|platform| self.capture(platform))
            .collect::<Vec<_>>()
            .join("+")
    }
}

/// The folder of the host's Chrome slot files, in the build volume's root. A
/// name that starts with a dot is one of the volume's own, which `builds
/// status` leaves out.
pub const CHROME_SLOTS_FOLDER: &str = ".chrome-slots";

/// What builds runs the checker with.
pub struct Checker<'a> {
    /// The checker's versions, which builds computes (builds' build.rs).
    pub versions: &'a CheckerVersions,
    /// The cache folder, which builds keeps on its build volume (it holds
    /// pinned Chrome and the scratch folders the design system is built in),
    /// and the folder of the SF Mono files the boards' pages load.
    pub folders: &'a boards::Folders,
}

impl Selection {
    fn mark_taken(
        &self,
        pictures: &pictures::Pictures,
        app: &App,
        tree: &str,
    ) -> Result<(), String> {
        // A mark says the folder keeps every shot of a prefix, and a run
        // with `--only` takes some of them.
        if !self.only.is_empty() {
            return Ok(());
        }
        pictures
            .mark_taken(
                app,
                tree,
                &taken_prefixes(app, &self.prefixes),
                self.windows,
            )
            .map_err(|error| error.to_string())
    }

    /// The apps the run takes shots of: those named with `--app`, else those
    /// the `--select` prefixes start with, else every app the settings give a
    /// capture command. Fails for a name that is no app of the settings.
    fn apps(&self, settings: &Settings) -> Result<Vec<App>, String> {
        let names: Vec<&str> = if !self.apps.is_empty() {
            self.apps.iter().map(String::as_str).collect()
        } else {
            self.prefixes.iter().map(Prefix::app).collect()
        };
        let mut apps = if names.is_empty() {
            settings.capturing_apps()
        } else {
            names
                .into_iter()
                .map(|name| {
                    settings.app(name).ok_or_else(|| {
                        format!(
                            "{name} is no app: .app-build names an app with an `app` line, and mac, ios, android and web need none"
                        )
                    })
                })
                .collect::<Result<Vec<App>, String>>()?
        };
        apps.sort();
        apps.dedup();
        Ok(apps)
    }
}

/// Takes the shots `selection` selects, each app's into the folder
/// `out_for` gives, with the repo's capture commands. With a picture folder
/// and an app source tree (<kept>), an app whose every selected shot the
/// folder keeps for the tree takes none and gets those, and each shot an
/// app takes is kept there. Returns the declared shots the selection
/// takes and those it leaves out because they take the focus and the run was
/// not given `--windows`.
fn capture(
    root: &Path,
    checker: &Checker,
    settings: &Settings,
    declared: &[Declared],
    selection: &Selection,
    kept: Option<Kept>,
    out_for: impl Fn(&App) -> PathBuf,
) -> Result<capture::Taken, String> {
    let mut all = capture::Taken {
        names: Vec::new(),
        not_taken: Vec::new(),
        failed: Vec::new(),
    };
    for app in &selection.apps(settings)? {
        let out = std::path::absolute(out_for(app)).map_err(|e| e.to_string())?;
        if let Some(Kept {
            pictures,
            tree,
            lacking: when_lacking,
        }) = kept
        {
            let taken = capture::taken(
                declared,
                app,
                &selection.prefixes,
                &selection.only,
                selection.windows,
                selection.base,
            )
            .map_err(|e| e.to_string())?;
            capture::clear(&out, app, &settings.apps).map_err(|e| e.to_string())?;
            let lacking = if when_lacking == WhenLacking::Retake {
                taken.names.clone()
            } else {
                pictures.take_shots(app, tree, &taken.names, &out)?
            };
            if lacking.is_empty() {
                crate::log::note(format_args!(
                    "took the {} {} shots of app tree {tree} from the picture folder; capturing none",
                    taken.names.len(),
                    app.name
                ));
                selection.mark_taken(pictures, app, tree)?;
                all.names.extend(taken.names);
                all.not_taken.extend(taken.not_taken);
                continue;
            }
            if when_lacking == WhenLacking::Refuse {
                return Err(format!(
                    "the picture folder keeps not every selected {} shot of app tree {tree}, and the run may capture none (--no-capture)",
                    app.name
                ));
            }
            // The capture before this run tried every selected shot: the
            // folder lacks those it wrote no usable shot of, which the run
            // reports as failed.
            if when_lacking == WhenLacking::FailEach {
                let kept: Vec<Name> = taken
                    .names
                    .iter()
                    .filter(|name| !lacking.contains(name))
                    .cloned()
                    .collect();
                let gone = pictures.take_shots(app, tree, &kept, &out)?;
                if !gone.is_empty() {
                    return Err(format!(
                        "the picture folder stopped keeping {} of app tree {tree} while the run took it",
                        gone.iter()
                            .map(Name::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                all.failed.extend(lacking.into_iter().map(|name| capture::Failed {
                    why: format!(
                        "the picture folder keeps no shot of {name} for app tree {tree}: the capture before this run wrote none (--after-capture)"
                    ),
                    name,
                }));
                all.names.extend(kept);
                all.not_taken.extend(taken.not_taken);
                continue;
            }
        }
        let taken = if backend::of(app.platform).holds_capture_code() {
            let command = settings::of_app(&settings.capture, app).map(Vec::as_slice);
            capture::capture(
                root,
                command,
                declared,
                app,
                &settings.apps,
                &selection.prefixes,
                &selection.only,
                selection.windows,
                selection.base,
                &capture::Target {
                    out: &out,
                    measure: &|names| board_sizes::measure(root, checker, settings, names),
                },
            )
        } else {
            let command = settings::of_app(&settings.stage, app).map(Vec::as_slice);
            capture::web::capture(&capture::web::Job {
                root,
                command,
                declared,
                app,
                apps: &settings.apps,
                prefixes: &selection.prefixes,
                only: &selection.only,
                base: selection.base,
                out: &out,
                settings,
                folders: checker.folders,
                deadline: render::chrome::DRAW_DEADLINE,
            })
        }
        .map_err(|e| e.to_string())?;
        if let Some(Kept { pictures, tree, .. }) = kept {
            pictures.keep_shots(app, tree, &taken.names, &out)?;
            // The mark says the folder keeps every shot the prefixes select,
            // which a failed shot makes untrue.
            if taken.failed.is_empty() {
                selection.mark_taken(pictures, app, tree)?;
            }
        }
        all.names.extend(taken.names);
        all.not_taken.extend(taken.not_taken);
        all.failed.extend(taken.failed);
    }
    Ok(all)
}

/// What a run with `--capture-only` ends with, once it took the shots: it
/// prints each shot the harness wrote no usable files of, and passes when
/// there is none. The run marks a prefix taken only when none failed
/// (`capture`), so a later run with `--no-capture` fails on a prefix whose
/// shots are missing.
fn capture_only_outcome(taken: &capture::Taken) -> bool {
    capture::print_failed(&taken.failed);
    taken.failed.is_empty()
}

/// A picture folder and the app source tree a run keeps its shots by.
#[derive(Clone, Copy)]
struct Kept<'a> {
    pictures: &'a pictures::Pictures,
    tree: &'a str,
    /// What the run does when the folder lacks a selected shot.
    lacking: WhenLacking,
}

/// What a run does when the picture folder lacks a selected shot of the app
/// tree.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WhenLacking {
    /// Capture every selected shot and keep them in the folder.
    Capture,
    /// Capture every selected shot, whether or not the folder keeps it, and
    /// replace the kept pictures (`--retake`).
    Retake,
    /// Fail the run, capturing none (`--no-capture`).
    Refuse,
    /// Report each shot the folder lacks as one the capture before this run
    /// wrote no usable shot of, capturing none (`--after-capture`).
    FailEach,
}

impl WhenLacking {
    fn of(no_capture: bool, after_capture: bool, retake: bool) -> Self {
        match (no_capture, after_capture, retake) {
            (_, true, _) => Self::FailEach,
            (true, false, _) => Self::Refuse,
            (false, false, true) => Self::Retake,
            (false, false, false) => Self::Capture,
        }
    }
}

/// The prefixes of <app> a run of <prefixes> takes every shot of: those of the
/// app, or the app's every shot when none is given.
fn taken_prefixes(app: &App, prefixes: &[Prefix]) -> Vec<Prefix> {
    if prefixes.is_empty() {
        return vec![Prefix::all_of(app)];
    }
    prefixes
        .iter()
        .filter(|prefix| prefix.app() == app.name)
        .cloned()
        .collect()
}

/// The commit at the checkout's head.
fn commit(root: &Path) -> Result<String, String> {
    let text = boards::git_text(
        boards::git(root).args(["rev-parse", "--short=9", "HEAD"]),
        "name the head commit",
    )
    .map_err(|e| e.to_string())?;
    Ok(text.trim().to_string())
}

/// The repo the program runs in: git's top of the working directory.
fn repository_root() -> Result<PathBuf, String> {
    let here =
        std::env::current_dir().map_err(|e| format!("cannot read the working directory: {e}"))?;
    let top = boards::git_text(
        boards::git(&here).args(["rev-parse", "--show-toplevel"]),
        "find the repo builds shots runs in",
    )
    .map_err(|e| e.to_string())?;
    Ok(PathBuf::from(top.trim()))
}

/// The header of the report of a run that took the shots <names> and tried
/// the shots its <outcome> lists as failed. The run's scenes are both, so
/// its capture version is that of their platforms: a run whose capture
/// failed before any shot is still a run of its platform.
fn header(
    checker: &Checker,
    names: &[Name],
    commit: String,
    base: Option<String>,
    outcome: &verify::Outcome,
) -> report::Header {
    let tried = names
        .iter()
        .chain(outcome.failed.iter().map(|failed| &failed.name));
    report::Header {
        capture_version: checker
            .versions
            .capture_of_run(tried.map(Name::platform).collect()),
        version: checker.versions.comparison.clone(),
        commit,
        base,
        runtime: outcome.runtime.clone(),
        chrome: format!("Chrome for Testing {}", render::chrome::PINNED),
    }
}

/// Prints the outcome, writes the report into `report_dir` and, in CI, the
/// step summary. True when nothing fails.
fn finish(
    outcome: &verify::Outcome,
    header: &report::Header,
    report_dir: &Path,
) -> Result<bool, String> {
    verify::print(outcome, header.base.as_deref(), &header.commit);
    report::write(report_dir, outcome, header)?;
    crate::log::note(format_args!(
        "report at {}",
        report_dir.join("index.html").display()
    ));
    if let Some(summary) = std::env::var_os("GITHUB_STEP_SUMMARY") {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&summary)
            .map_err(|e| format!("cannot open the step summary: {e}"))?;
        file.write_all(report::summary(outcome, header).as_bytes())
            .map_err(|e| format!("cannot write the step summary: {e}"))?;
    }
    Ok(outcome.passed())
}

fn run(checker: &Checker, action: Action) -> Result<bool, String> {
    let root = repository_root()?;
    let settings = Settings::load(&root).map_err(|e| e.to_string())?;
    let read_declared = || declared::read(&root, &settings.declared).map_err(|e| e.to_string());
    match action {
        Action::Run {
            selection,
            before,
            empty_before,
            pictures,
            app_tree,
            no_capture,
            after_capture,
            retake,
            capture_only,
        } => {
            // The one time the run marks each picture it takes used.
            let now = std::time::SystemTime::now();
            let pictures = pictures.map(|dir| pictures::Pictures::new(dir, now));
            let before = match (before.as_slice(), empty_before) {
                ([], None) => None,
                ([], Some(commit)) => {
                    crate::log::note(format_args!(
                        "comparing with an empty run of {commit}: every scene is new"
                    ));
                    Some(before::Before::empty(&commit))
                }
                ([first, rest @ ..], _) => {
                    let mut runs = Vec::new();
                    for path in std::iter::once(first).chain(rest) {
                        let run = before::Before::load(path, &checker.versions.comparison)?;
                        crate::log::note(format_args!(
                            "comparing with the run of {} ({})",
                            run.commit(),
                            path.display()
                        ));
                        runs.push(run);
                    }
                    let first = runs.remove(0);
                    Some(before::Before::merge(first, runs))
                }
            };
            let declared = read_declared()?;
            let shots = root.join("shots");
            let kept = pictures
                .as_ref()
                .zip(app_tree.as_deref())
                .map(|(pictures, tree)| Kept {
                    pictures,
                    tree,
                    lacking: WhenLacking::of(no_capture, after_capture, retake),
                });
            let taken = capture(
                &root,
                checker,
                &settings,
                &declared,
                &selection,
                kept,
                |app| shots.join(&app.name),
            )?;
            if capture_only {
                return Ok(capture_only_outcome(&taken));
            }
            let outcome = verify::verify(&verify::Verification {
                root: &root,
                settings: &settings,
                checker,
                names: &taken.names,
                not_taken: &taken.not_taken,
                failed: &taken.failed,
                declared: &declared,
                shots_for: &|app| shots.join(&app.name),
                out: &shots,
                comparison: match (&before, selection.base) {
                    (Some(_), true) => unreachable!("clap refuses --base with --before"),
                    (Some(before), false) => verify::Comparison::Before(before),
                    (None, true) => verify::Comparison::Base,
                    (None, false) => verify::Comparison::Nothing,
                },
                pictures: pictures.as_ref(),
            })?;
            let base = before.as_ref().map(|b| b.commit().to_string());
            let header = header(checker, &taken.names, commit(&root)?, base, &outcome);
            finish(&outcome, &header, &shots.join("report"))
        }
        Action::Scenes { selection } => {
            let declared = read_declared()?;
            let mut count = 0;
            for app in &selection.apps(&settings)? {
                let taken = capture::taken(
                    &declared,
                    app,
                    &selection.prefixes,
                    &selection.only,
                    selection.windows,
                    selection.base,
                )
                .map_err(|e| e.to_string())?;
                count += taken.names.len();
            }
            println!("{count}");
            Ok(true)
        }
        Action::Capture { selection, out } => {
            let declared = read_declared()?;
            let taken = capture(
                &root,
                checker,
                &settings,
                &declared,
                &selection,
                None,
                |_| out.clone(),
            )?;
            capture::print_failed(&taken.failed);
            Ok(taken.failed.is_empty())
        }
        Action::Check { shots, out, sha } => {
            let declared = read_declared()?;
            let names: Vec<Name> = declared.iter().map(|d| d.name.clone()).collect();
            for app in &settings.capturing_apps() {
                let wanted: Vec<Name> = names.iter().filter(|n| n.app() == app).cloned().collect();
                capture::check_complete(&shots, app, &settings.apps, &wanted, &names)
                    .map_err(|e| e.to_string())?;
            }
            let outcome = verify::verify(&verify::Verification {
                root: &root,
                settings: &settings,
                checker,
                names: &names,
                not_taken: &[],
                failed: &[],
                declared: &declared,
                shots_for: &|_| shots.clone(),
                out: &out,
                comparison: verify::Comparison::Nothing,
                pictures: None,
            })?;
            let header = header(checker, &names, sha, None, &outcome);
            finish(&outcome, &header, &out)
        }
        Action::Lint => {
            let declared = read_declared()?;
            let previews = names::Previews::of(&root)?;
            let problems = lint::problems(&root, &settings.preview_calls, &previews, &declared);
            for problem in &problems {
                crate::log::note(&problem.sentence);
            }
            let design_only = component_files::design_only_problems(&root, &previews, &settings)?;
            for problem in &design_only {
                crate::log::note(problem);
            }
            Ok(problems.is_empty() && design_only.is_empty())
        }
        Action::Components { components } => {
            let declared = read_declared()?;
            let previews = names::Previews::of(&root)?;
            let listing = component_files::list(&root, &previews, &settings, &declared)?;
            component_files::check_names(&listing, &components)?;
            for line in component_files::lines(&listing, &components) {
                crate::log::outcome(line);
            }
            Ok(true)
        }
        Action::States(args) => states::command(checker, &root, args),
        Action::Draws(args) => draws::command(checker, &root, args),
        Action::Version | Action::Recheck { .. } | Action::Chrome | Action::Harness { .. } => {
            unreachable!("`main` runs these before it reads a repo")
        }
        Action::Runtime => {
            let checked = render::runtime::check(&root).map_err(|e| e.to_string())?;
            crate::log::note(format_args!(
                "runtime {}: {}",
                checked.copy.sha256, checked.said
            ));
            Ok(true)
        }
    }
}

/// Writes the harness of the platform <platform> names into <into>
/// (harness.rs).
fn write_harness(platform: &str, into: &Path) -> Result<(), String> {
    let harness = names::Platform::parse(platform)
        .and_then(|platform| backend::of(platform).harness())
        .ok_or_else(|| {
            format!(
                "the checker holds no harness for {platform}: it holds mac's, ios's and android's"
            )
        })?;
    harness.write_bundle(into).map_err(|e| e.to_string())
}

/// Runs `builds shots <args>`: parses <args>, the words after `builds
/// shots`, and runs the command they name. Returns whether the command
/// passed, after it printed why not. Prints clap's usage and exits the
/// process when <args> name no command.
pub fn main(checker: &Checker, args: &[String]) -> bool {
    let cli =
        Cli::parse_from(std::iter::once("builds shots").chain(args.iter().map(String::as_str)));
    let outcome = match cli.action {
        Action::Version => {
            println!("boards {}", checker.versions.boards);
            for platform in Platform::ALL {
                println!(
                    "capture {} {}",
                    platform.word(),
                    checker.versions.capture(platform)
                );
            }
            println!("comparison {}", checker.versions.comparison);
            Ok(true)
        }
        Action::Chrome => {
            let started = tokio::runtime::Runtime::new()
                .map_err(|e| e.to_string())
                .map(|runtime| runtime.block_on(render::chrome::start(checker.folders)));
            started.map(|started| {
                println!("{}", started.line());
                true
            })
        }
        Action::Harness { platform, into } => write_harness(&platform, &into).map(|()| true),
        Action::Recheck { report } => {
            recheck::text(&report, &checker.versions.comparison).map(|text| {
                println!("{text}");
                true
            })
        }
        action => run(checker, action),
    };
    outcome.unwrap_or_else(|message| {
        crate::log::note(message);
        false
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::Apps;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("builds shots").chain(args.iter().copied()))
    }

    #[test]
    fn a_run_names_the_merge_base_s_own_run_or_a_before_run_never_both() {
        assert!(parse(&["run", "--base"]).is_ok());
        assert!(parse(&["run", "--before", "findings.json"]).is_ok());
        let error = parse(&["run", "--base", "--before", "findings.json"])
            .err()
            .expect("clap refuses the two flags together");
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }

    #[test]
    fn a_capture_only_run_needs_the_picture_folder_and_refuses_a_comparison_or_a_failing_capture() {
        let ok = parse(&[
            "run",
            "--capture-only",
            "--pictures",
            "pictures",
            "--app-tree",
            "tree",
            "--select",
            "mac.a.",
            "--select",
            "mac.b.",
        ]);
        assert!(ok.is_ok());
        for refused in [
            &["--before", "findings.json"][..],
            &["--no-capture"][..],
            &["--base"][..],
        ] {
            let mut args = vec![
                "run",
                "--capture-only",
                "--pictures",
                "pictures",
                "--app-tree",
                "tree",
            ];
            args.extend_from_slice(refused);
            let error = parse(&args)
                .err()
                .unwrap_or_else(|| panic!("clap refuses --capture-only with {refused:?}"));
            assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
        }
        let error = parse(&["run", "--capture-only"])
            .err()
            .expect("without an app tree the shots have nowhere to be kept");
        assert_eq!(
            error.kind(),
            clap::error::ErrorKind::MissingRequiredArgument
        );
    }

    /// A shot's element list and picture, as a harness writes them.
    fn write_shot(dir: &Path, name: &str) {
        let name = Name::parse(name, &Apps::default()).unwrap();
        let list = crate::shots::tests::LIST.replace("mac.welcome.a", &name.to_string());
        crate::shots::tests::write_pair(dir, &name, &list, 800, 380);
    }

    fn declared(names: &[&str]) -> Vec<Declared> {
        names
            .iter()
            .map(|name| Declared {
                name: Name::parse(name, &Apps::default()).unwrap(),
                file: PathBuf::from("Scenes.swift"),
                marks: crate::declared::Marks::default(),
            })
            .collect()
    }

    #[test]
    fn one_capture_of_several_prefixes_fills_the_picture_folder_so_each_prefix_runs_without_capturing()
     {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        std::fs::create_dir_all(&ready).unwrap();
        // The frames of the boards, which a capture measures before it starts.
        let canvas = dir.path().join(boards::CANVAS);
        std::fs::create_dir_all(canvas.parent().unwrap()).unwrap();
        std::fs::write(&canvas, r#"{"boards": {}}"#).unwrap();
        write_shot(&ready, "mac.welcome.a");
        write_shot(&ready, "mac.settings.b");
        let script = dir.path().join("copy.sh");
        std::fs::write(
            &script,
            format!("cp {}/* \"$BUILDS_SHOTS_OUT\"\n", ready.display()),
        )
        .unwrap();
        let settings =
            Settings::parse(&format!("shots-capture mac sh {}\n", script.display())).unwrap();
        let versions = CheckerVersions {
            boards: "c".to_string(),
            mac: "c".to_string(),
            ios: "c".to_string(),
            android: "c".to_string(),
            web: "c".to_string(),
            comparison: "k".to_string(),
        };
        let folders = boards::Folders {
            cache: dir.path().to_path_buf(),
            fonts: None,
            volume: dir.path().to_path_buf(),
        };
        let checker = Checker {
            versions: &versions,
            folders: &folders,
        };
        let shots = declared(&["mac.welcome.a", "mac.settings.b", "mac.other.c"]);
        let pictures =
            pictures::Pictures::new(dir.path().join("pictures"), std::time::SystemTime::now());
        let selection = |prefixes: &[&str]| Selection {
            apps: Vec::new(),
            prefixes: prefixes.iter().map(|p| Prefix::parse(p).unwrap()).collect(),
            only: Vec::new(),
            windows: false,
            base: false,
        };
        let kept = |lacking| {
            Some(Kept {
                pictures: &pictures,
                tree: "tree",
                lacking,
            })
        };
        let out = |_: &App| dir.path().join("out");
        let first = capture(
            dir.path(),
            &checker,
            &settings,
            &shots,
            &selection(&["mac.welcome.", "mac.settings."]),
            kept(WhenLacking::Capture),
            out,
        )
        .unwrap();
        assert!(capture_only_outcome(&first));
        let marks = |prefix: &str| {
            dir.path()
                .join(format!("pictures/mac/tree/.taken/{prefix}@no-windows"))
        };
        assert!(marks("mac.welcome.").is_file());
        assert!(marks("mac.settings.").is_file());
        // A run of one prefix that may capture none takes its shots from the folder.
        std::fs::remove_dir_all(&ready).unwrap();
        let second = capture(
            dir.path(),
            &checker,
            &settings,
            &shots,
            &selection(&["mac.settings."]),
            kept(WhenLacking::Refuse),
            out,
        )
        .unwrap();
        assert_eq!(
            second.names,
            vec![Name::parse("mac.settings.b", &Apps::default()).unwrap()]
        );
    }

    /// The lane's one capture of several prefixes can fail on some shots:
    /// each prefix's run after it reports the shots the folder lacks as
    /// failed, so a merge base's run still caches what the branch compares
    /// with. A run with no capture before it that finds a shot missing from
    /// the folder fails, merge base or not.
    #[test]
    fn a_run_after_a_capture_fails_each_shot_the_folder_lacks() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::parse("shots-capture mac false\n").unwrap();
        let versions = CheckerVersions {
            boards: "c".to_string(),
            mac: "c".to_string(),
            ios: "c".to_string(),
            android: "c".to_string(),
            web: "c".to_string(),
            comparison: "k".to_string(),
        };
        let folders = boards::Folders {
            cache: dir.path().to_path_buf(),
            fonts: None,
            volume: dir.path().to_path_buf(),
        };
        let checker = Checker {
            versions: &versions,
            folders: &folders,
        };
        let shots = declared(&["mac.welcome.a", "mac.welcome.b"]);
        let pictures =
            pictures::Pictures::new(dir.path().join("pictures"), std::time::SystemTime::now());
        let kept_shots = dir.path().join("kept");
        std::fs::create_dir_all(&kept_shots).unwrap();
        write_shot(&kept_shots, "mac.welcome.a");
        let mac = App::named_for(Platform::Mac);
        pictures
            .keep_shots(
                &mac,
                "tree",
                &[Name::parse("mac.welcome.a", &Apps::default()).unwrap()],
                &kept_shots,
            )
            .unwrap();
        let selection = Selection {
            apps: Vec::new(),
            prefixes: vec![Prefix::parse("mac.welcome.").unwrap()],
            only: Vec::new(),
            windows: false,
            base: true,
        };
        let kept = |lacking| {
            Some(Kept {
                pictures: &pictures,
                tree: "tree",
                lacking,
            })
        };
        let out = |_: &App| dir.path().join("out");
        let taken = capture(
            dir.path(),
            &checker,
            &settings,
            &shots,
            &selection,
            kept(WhenLacking::FailEach),
            out,
        )
        .unwrap();
        assert_eq!(
            taken.names,
            vec![Name::parse("mac.welcome.a", &Apps::default()).unwrap()]
        );
        assert_eq!(taken.failed.len(), 1);
        assert_eq!(taken.failed[0].name.to_string(), "mac.welcome.b");
        assert!(
            taken.failed[0].why.contains("app tree tree"),
            "{}",
            taken.failed[0].why
        );
        let refused = capture(
            dir.path(),
            &checker,
            &settings,
            &shots,
            &selection,
            kept(WhenLacking::Refuse),
            out,
        )
        .expect_err("a run with no capture before it fails on a shot the folder lacks");
        assert!(refused.contains("--no-capture"), "{refused}");
    }

    /// A merge base whose capture fails to build writes no shot, and its run
    /// is still a run of the platform: builds keys the runs it compares with
    /// on the platform's capture version, which the findings.json names.
    #[test]
    fn a_run_whose_every_shot_failed_names_the_capture_version_of_their_platform() {
        let versions = CheckerVersions {
            boards: "b".to_string(),
            mac: "m".to_string(),
            ios: "i".to_string(),
            android: "a".to_string(),
            web: "w".to_string(),
            comparison: "k".to_string(),
        };
        let folders = boards::Folders {
            cache: PathBuf::from("cache"),
            fonts: None,
            volume: PathBuf::from("volume"),
        };
        let checker = Checker {
            versions: &versions,
            folders: &folders,
        };
        let outcome = verify::Outcome {
            runtime: String::new(),
            checked: Vec::new(),
            problems: Vec::new(),
            lists: Default::default(),
            not_taken: Vec::new(),
            failed: vec![capture::Failed {
                name: Name::parse("ios.component.row.a", &Apps::default()).unwrap(),
                why: "missing: the harness wrote no ios.component.row.a@ios.png".to_string(),
            }],
            components: Default::default(),
        };
        let header = header(&checker, &[], "abc".to_string(), None, &outcome);
        assert_eq!(header.capture_version, "i");
    }

    #[test]
    fn a_run_takes_the_apps_it_names_or_its_prefixes_start_or_its_capture_lines_give() {
        let settings = Settings::parse(
            "app windows web\nshots-capture mac ./a.sh\nshots-stage windows ./b.sh {shot}\n",
        )
        .unwrap();
        let selection = |apps: &[&str], prefixes: &[&str]| Selection {
            apps: apps.iter().map(|a| a.to_string()).collect(),
            prefixes: prefixes.iter().map(|p| Prefix::parse(p).unwrap()).collect(),
            only: Vec::new(),
            windows: false,
            base: false,
        };
        let names = |selection: &Selection| -> Result<Vec<String>, String> {
            Ok(selection
                .apps(&settings)?
                .into_iter()
                .map(|app| app.name)
                .collect())
        };
        assert_eq!(names(&selection(&[], &[])).unwrap(), ["mac", "windows"]);
        assert_eq!(
            names(&selection(&[], &["windows.main."])).unwrap(),
            ["windows"]
        );
        assert_eq!(
            names(&selection(&["windows", "mac"], &["mac.a."])).unwrap(),
            ["mac", "windows"]
        );
        let error = names(&selection(&[], &["tv.main."])).unwrap_err();
        assert!(error.contains("tv is no app"), "{error}");
    }
}
