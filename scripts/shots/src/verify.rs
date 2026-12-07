//! Checking shots against their boards: drawing the boards the picture
//! folder lacks (pictures.rs), the
//! comparison, the comparison with a before run (before.rs), the lists and
//! the components' capture files.

use crate::Checker;
use crate::before::{Against, Before, Compared};
use crate::capture::Failed;
use crate::compare::{self, Finding, Side, Slots, Warning};
use crate::component_files::{self, Listing};
use crate::declared::Declared;
use crate::design::{self, DesignSystem};
use crate::findings_file::{Seen, What};
use crate::lint::{self, Problem};
use crate::lists::{self, Lists};
use crate::names::{App, Name, Previews};
use crate::pictures::Pictures;
use crate::render::serve::Tree;
use crate::render::{self, runtime};
use crate::report;
use crate::settings::Settings;
use crate::shots::{ElementList, Picture, Shot};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What a run's pairs are compared with.
#[derive(Clone, Copy)]
pub(crate) enum Comparison<'a> {
    /// No run: every pair with a finding fails the run.
    Nothing,
    /// The run of the branch's merge base (`run --base`), which makes the run
    /// that the branch's run compares with: it has no before run, and no pair
    /// with a finding fails it.
    Base,
    /// A before run: only the pairs worse against it fail the run.
    Before(&'a Before),
}

/// What a verification looks at and may write.
pub(crate) struct Verification<'a> {
    pub(crate) root: &'a Path,
    /// The repo's screenshot settings.
    pub(crate) settings: &'a Settings,
    /// The checker's versions, whose boards version keys the board pictures it
    /// draws, and its cache folder, where the design system is built and Chrome is kept.
    pub(crate) checker: &'a Checker<'a>,
    /// The shots to check.
    pub(crate) names: &'a [Name],
    /// Declared shots this run left out because they need a window.
    pub(crate) not_taken: &'a [Name],
    /// Selected shots the capture wrote no usable shot of; each fails the
    /// run.
    pub(crate) failed: &'a [Failed],
    /// Every shot the harnesses declare.
    pub(crate) declared: &'a [Declared],
    /// Where each app's captured files are.
    pub(crate) shots_for: &'a dyn Fn(&App) -> PathBuf,
    /// Where the boards are rendered, in `boards/`.
    pub(crate) out: &'a Path,
    /// What the pairs are compared with.
    pub(crate) comparison: Comparison<'a>,
    /// The folder of the board pictures earlier runs drew (pictures.rs):
    /// with one, the run draws only the boards it lacks and keeps each new
    /// drawing there; with none, it draws every board.
    pub(crate) pictures: Option<&'a Pictures>,
}

/// One pair that was compared.
pub(crate) struct Checked {
    pub(crate) name: Name,
    pub(crate) board: ElementList,
    pub(crate) shot: ElementList,
    /// The matched elements: (board index, shot index).
    pub(crate) pairs: Vec<(usize, usize)>,
    /// How far the shot's frame sits right and down of the board's.
    pub(crate) offset: (f64, f64),
    pub(crate) board_png: PathBuf,
    /// The hash of everything the board's picture depends on
    /// (`render::hashes`): two runs whose pairs of a scene have the same
    /// hash drew the same board.
    pub(crate) board_hash: String,
    pub(crate) shot_png: PathBuf,
    pub(crate) findings: Vec<Finding>,
    pub(crate) warnings: Vec<Warning>,
    /// Where the pair stands against the before run; None when the run has
    /// none.
    pub(crate) against: Option<Against>,
}

impl Checked {
    /// The pair's findings as records, which a before run's records are
    /// compared with.
    fn whats(&self) -> Vec<What> {
        self.findings.iter().map(What::from).collect()
    }

    /// The pair's warnings as records, as `whats` gives its findings.
    fn warned_whats(&self) -> Vec<What> {
        self.warnings.iter().map(What::from).collect()
    }

    /// Whether the pair's findings fail the run.
    pub(crate) fn findings_fail(&self) -> bool {
        match self.against {
            None => !self.findings.is_empty(),
            Some(Against::Worse { findings, .. }) => findings,
            Some(
                Against::New | Against::Held { .. } | Against::Unrendered { .. } | Against::Base,
            ) => false,
        }
    }

    /// Whether the warning at <at> fails the run, since the before run lacks
    /// it.
    pub(crate) fn warning_is_new(&self, at: usize) -> bool {
        matches!(&self.against, Some(Against::Worse { warnings, .. }) if warnings.contains(&at))
    }

    /// The warnings that fail the run.
    pub(crate) fn new_warnings(&self) -> impl Iterator<Item = &Warning> {
        self.warnings
            .iter()
            .enumerate()
            .filter(|(at, _)| self.warning_is_new(*at))
            .map(|(_, warning)| warning)
    }
}

pub(crate) struct Outcome {
    /// What the run says of the runtime copy it drew the boards with.
    pub(crate) runtime: String,
    pub(crate) checked: Vec<Checked>,
    pub(crate) problems: Vec<Problem>,
    pub(crate) lists: Lists,
    /// Declared shots the run was not given the means to take (they need a
    /// window); neither checked nor failing.
    pub(crate) not_taken: Vec<Name>,
    /// Selected shots the capture wrote no usable shot of, with why; each
    /// fails the run and has no pair.
    pub(crate) failed: Vec<Failed>,
    /// Each component's capture file and its gaps, which fail nothing.
    pub(crate) components: Listing,
}

impl Outcome {
    /// Whether the pair fails the run: the run has no before run and the
    /// pair has findings, or the pair is worse against the before run. A pair
    /// the before run did not check shows its findings and warnings for the
    /// first time, so they are listed. A pair the before run never rendered
    /// has no picture to be worse than, and the merge base's own run fails no
    /// pair.
    pub(crate) fn gated(pair: &Checked) -> bool {
        match pair.against {
            None => !pair.findings.is_empty(),
            Some(Against::Worse { .. }) => true,
            Some(
                Against::New | Against::Held { .. } | Against::Unrendered { .. } | Against::Base,
            ) => false,
        }
    }

    /// The pairs that fail the run.
    pub(crate) fn failing(&self) -> impl Iterator<Item = &Checked> {
        self.checked.iter().filter(|c| Self::gated(c))
    }

    /// The pairs with findings that are listed and do not fail the run.
    pub(crate) fn listed(&self) -> impl Iterator<Item = &Checked> {
        self.checked
            .iter()
            .filter(|c| !c.findings.is_empty() && !Self::gated(c))
    }

    /// The pairs the before run never rendered, with or without findings.
    pub(crate) fn unrendered(&self) -> impl Iterator<Item = &Checked> {
        self.checked
            .iter()
            .filter(|c| matches!(c.against, Some(Against::Unrendered { .. })))
    }

    /// The scenes that fail the run, sorted and each once: the pairs that
    /// fail it, the scenes the capture wrote no usable shot of, and
    /// the shots with a problem.
    pub(crate) fn failing_scenes(&self) -> Vec<String> {
        let names: std::collections::BTreeSet<String> = self
            .failing()
            .map(|pair| pair.name.to_string())
            .chain(self.failed.iter().map(|failed| failed.name.to_string()))
            .chain(self.problems.iter().map(|problem| problem.name.clone()))
            .collect();
        names.into_iter().collect()
    }

    /// Whether nothing fails: no gated pair, no shot without a board and no
    /// shot the capture failed.
    pub(crate) fn passed(&self) -> bool {
        self.problems.is_empty() && self.failed.is_empty() && self.failing().next().is_none()
    }
}

/// A board's drawing: its element list, its decoded picture and the file the
/// picture came from.
pub(crate) struct Drawn {
    pub(crate) list: ElementList,
    pub(crate) picture: Picture,
    pub(crate) png: PathBuf,
    /// The board's hash (`Checked::board_hash`).
    pub(crate) hash: String,
}

/// The areas of the board <list> that the picture check leaves out: its unshot
/// parts, and its slots, which are areas its picture draws a stand-in for.
fn left_out_of(list: &ElementList) -> Vec<crate::shots::Bounds> {
    list.unshot
        .iter()
        .copied()
        .chain(Slots::new(&list.slots, list.size).covered())
        .collect()
}

/// Compares the board <board> with the shot <shot> (whose picture is the file
/// <shot_png>) as the scene <name>. The pair stands against no before run.
pub(crate) fn compare_pair(name: &Name, board: Drawn, shot: &Shot, shot_png: PathBuf) -> Checked {
    let Drawn {
        list,
        picture,
        png: board_png,
        hash: board_hash,
    } = board;
    let result = compare::compare(
        name.platform(),
        &list.elements,
        &shot.list.elements,
        Slots::new(&list.slots, list.size),
    );
    let board_unshot = left_out_of(&list);
    let warnings = compare::warnings(
        name.platform(),
        &Side {
            elements: &list.elements,
            picture: &picture,
            scale: list.scale,
            unshot: &board_unshot,
        },
        &Side {
            elements: &shot.list.elements,
            picture: &shot.picture,
            scale: shot.list.scale,
            unshot: &shot.list.unshot,
        },
        list.window.as_ref(),
        &result.pairs,
    );
    Checked {
        name: name.clone(),
        offset: compare::geometry::frame_offset(&list.elements, &shot.list.elements, &result.pairs),
        pairs: result
            .pairs
            .iter()
            .map(|(b, s)| (b.index, s.index))
            .collect(),
        board: list,
        shot: shot.list.clone(),
        board_png,
        board_hash,
        shot_png,
        findings: result.findings,
        warnings,
        against: None,
    }
}

pub(crate) fn verify(job: &Verification) -> Result<Outcome, String> {
    let root = job.root;
    let runtime = runtime::check(root).map_err(|e| e.to_string())?;
    let design = DesignSystem::of(root, job.checker.folders).map_err(|e| e.to_string())?;

    let previews = Previews::of(root)?;
    let problems = lint::problems(root, &job.settings.preview_calls, &previews, job.declared);
    let boardless = |name: &Name| problems.iter().any(|p| p.name == name.to_string());
    let names: Vec<Name> = job
        .names
        .iter()
        .filter(|n| !boardless(n))
        .cloned()
        .collect();

    let mut shots = BTreeMap::new();
    for name in &names {
        let shot = Shot::load(&(job.shots_for)(name.app()), name).map_err(|e| e.to_string())?;
        shots.insert(name.clone(), shot);
    }

    let boards = job.out.join("boards");
    let tree = Tree {
        root,
        design: &design,
        runtime: runtime.copy.text,
    };
    let scales: render::Scales = shots
        .iter()
        .map(|(name, shot)| (name.clone(), shot.list.scale))
        .collect();
    let hashes = render::hashes(
        root,
        &scales,
        &previews,
        &design,
        runtime.copy.sha256,
        &job.checker.versions.boards,
        job.settings,
    )?;
    render::Drawer {
        tree,
        settings: job.settings,
        previews: &previews,
        folders: job.checker.folders,
    }
    .boards_into(job.pictures, &hashes, &scales, &boards)?;
    let mut checked = Vec::new();
    for name in &names {
        let list =
            ElementList::load(&boards.join(format!("{name}.json"))).map_err(|e| e.to_string())?;
        let hash_path = boards.join(render::hash_file(name));
        let hash_text = std::fs::read_to_string(&hash_path)
            .map_err(|e| format!("cannot read {}: {e}", hash_path.display()))?;
        let picture_file = boards.join(format!("{name}.png"));
        let picture = report::load_picture(&picture_file)?;
        let mut pair = compare_pair(
            name,
            Drawn {
                list,
                picture,
                png: picture_file,
                hash: hash_text,
            },
            &shots[name],
            (job.shots_for)(name.app()).join(name.file_name("png")),
        );
        pair.against = match job.comparison {
            Comparison::Nothing => None,
            Comparison::Base => Some(Against::Base),
            Comparison::Before(before) => Some(against(before, &pair, &shots[name])?),
        };
        checked.push(pair);
    }
    let ready = design::ready_boards(root).map_err(|e| e.to_string())?;
    let lists = lists::lists(&hashed_all(job.declared), &ready, &problems);
    let components = component_files::list(root, &previews, job.settings, job.declared)?;
    Ok(Outcome {
        runtime: runtime.said,
        checked,
        problems,
        lists,
        not_taken: job.not_taken.to_vec(),
        failed: job.failed.to_vec(),
        components,
    })
}

/// Where <pair>, whose shot is <shot>, stands against the run <before>.
fn against(before: &Before, pair: &Checked, shot: &Shot) -> Result<Against, String> {
    let scene = pair.name.to_string();
    let (findings, warnings) = (pair.whats(), pair.warned_whats());
    Ok(match before.drawn(&scene) {
        None => before.against(&scene, &findings, &warnings, None),
        Some((board, report)) if board == pair.board_hash => {
            // The pictures are read only for a region to judge by them.
            let has_region = pair
                .warnings
                .iter()
                .any(|w| matches!(w, Warning::Region { .. }));
            let regions = if has_region {
                let base = report::load_shot(report, &scene)?;
                let picture = report::load_picture(&pair.board_png)?;
                regions_past(&base, &picture, pair, shot)
            } else {
                BTreeSet::new()
            };
            before.against(&scene, &findings, &warnings, Some(&regions))
        }
        Some((_, report)) if keeps_shot(report, &scene)? => {
            against_on_this_board(report, pair, shot)?
        }
        Some(_) => before
            .against(&scene, &findings, &warnings, None)
            .on_old_board(),
    })
}

/// Where <pair>, whose shot is <shot>, stands against the shot that the report
/// in <report> keeps, compared with the pair's board.
fn against_on_this_board(report: &Path, pair: &Checked, shot: &Shot) -> Result<Against, String> {
    let scene = pair.name.to_string();
    let base = report::load_shot(report, &scene)?;
    let picture = report::load_picture(&pair.board_png)?;
    let regions = regions_past(&base, &picture, pair, shot);
    let base_pair = compare_pair(
        &pair.name,
        Drawn {
            list: pair.board.clone(),
            picture,
            png: pair.board_png.clone(),
            hash: pair.board_hash.clone(),
        },
        &base,
        report.join(report::shot_picture(&scene)),
    );
    Ok(Compared {
        findings: &base_pair.whats(),
        warnings: &base_pair.warned_whats(),
        seen: Some(&Seen::of(&base_pair)),
    }
    .judge(&pair.whats(), &pair.warned_whats(), Some(&regions)))
}

/// Whether the report in <report> keeps the shot of <scene>: its picture and
/// its element list.
fn keeps_shot(report: &Path, scene: &str) -> Result<bool, String> {
    for file in [report::shot_picture(scene), report::shot_list(scene)] {
        let path = report.join(file);
        if !path
            .try_exists()
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The positions of the region warnings of <pair>, whose shot is <shot> and
/// whose board's picture is <board_picture>, where the shot differs from the
/// board and the before run's shot <base> did not.
fn regions_past(
    base: &Shot,
    board_picture: &Picture,
    pair: &Checked,
    shot: &Shot,
) -> BTreeSet<usize> {
    let board_unshot = left_out_of(&pair.board);
    let board = Side {
        elements: &pair.board.elements,
        picture: board_picture,
        scale: pair.board.scale,
        unshot: &board_unshot,
    };
    let platform = pair.name.platform();
    let matched = |shot: &'_ Shot| {
        compare::compare(
            platform,
            &pair.board.elements,
            &shot.list.elements,
            Slots::new(&pair.board.slots, pair.board.size),
        )
        .pairs
    };
    fn side(shot: &Shot) -> Side<'_> {
        Side {
            elements: &shot.list.elements,
            picture: &shot.picture,
            scale: shot.list.scale,
            unshot: &shot.list.unshot,
        }
    }
    compare::regions_past(
        platform,
        &board,
        pair.board.window.as_ref(),
        &compare::Matched {
            side: side(shot),
            pairs: matched(shot),
        },
        &compare::Matched {
            side: side(base),
            pairs: matched(base),
        },
        &pair.warnings,
    )
}

fn hashed_all(declared: &[Declared]) -> Vec<Name> {
    declared.iter().map(|d| d.name.clone()).collect()
}

/// The mark a line of the pair gets for where it stands against the before
/// run.
pub(crate) fn note(against: Option<&Against>) -> &'static str {
    match against {
        Some(Against::New) => "new against the base",
        Some(Against::Worse { .. }) => "worse than the base",
        Some(Against::Unrendered { .. }) => "the base never rendered it",
        Some(Against::Base) => "the merge base's own run",
        Some(Against::Held { .. }) | None => "",
    }
}

/// The note as a bracketed suffix of a line, empty when there is none.
pub(crate) fn mark(against: Option<&Against>) -> String {
    match note(against) {
        "" => String::new(),
        note => format!(" ({note})"),
    }
}

/// The line that says why the before run has no shot of <pair>, when it
/// never rendered it.
pub(crate) fn unrendered_line(pair: &Checked) -> Option<String> {
    match &pair.against {
        Some(against @ Against::Unrendered { why }) => {
            Some(format!("{}: {}: {why}", pair.name, note(Some(against))))
        }
        _ => None,
    }
}

/// The line that says <pair> is judged against what the before run found on
/// its own board, when it is.
pub(crate) fn old_board_line(pair: &Checked) -> Option<String> {
    matches!(
        pair.against,
        Some(Against::Held { old_board: true } | Against::Worse { old_board: true, .. })
    )
    .then(|| {
        format!(
            "{}: the branch changes its board and the base's run keeps no picture of its shot, so it is compared with what the base found on the old board",
            pair.name
        )
    })
}

/// The lines for the warnings that fail the run because the run of <base>
/// lacks them: each names its scene, the warning and its kind, and the last
/// says how to record whether a kind of warning is real or noise.
pub(crate) fn new_warning_lines(checked: &[Checked], base: &str, commit: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for pair in checked {
        for warning in pair.new_warnings() {
            lines.push(format!(
                "FAIL {}: new warning ({}), which the run of the base {base} lacks: {}",
                pair.name,
                What::from(warning).kind(),
                warning.sentence()
            ));
        }
    }
    if !lines.is_empty() {
        lines.push(format!(
            "A new warning fails the run. Record for each scene and kind above whether it is a real difference, which should be a finding, or noise, which should not warn: `builds shots warning-call <repo> {commit} <scene> <kind> real|noise --why TEXT`"
        ));
    }
    lines
}

/// Prints what the run of <commit> found: the pairs that fail it first, then
/// the pairs whose findings are only listed, then a summary naming both.
/// <base> is the commit of the before run, when the run has one.
pub(crate) fn print(outcome: &Outcome, base: Option<&str>, commit: &str) {
    for problem in &outcome.problems {
        crate::log::outcome(&problem.sentence);
    }
    crate::capture::print_failed(&outcome.failed);
    for (label, fail) in [("FAIL ", true), ("listed, does not fail the run: ", false)] {
        for pair in outcome.checked.iter().filter(|c| c.findings_fail() == fail) {
            // A pair that only a new warning fails holds the base's findings.
            let against = pair
                .against
                .as_ref()
                .filter(|_| fail || !Outcome::gated(pair));
            for finding in &pair.findings {
                crate::log::outcome(format_args!(
                    "{label}{}{}: {}",
                    pair.name,
                    mark(against),
                    finding.sentence()
                ));
            }
        }
    }
    if let Some(base) = base {
        for line in new_warning_lines(&outcome.checked, base, commit) {
            crate::log::outcome(line);
        }
    }
    for pair in &outcome.checked {
        // The mark of a worse pair is for what fails it, not for the warnings
        // the base has.
        let against = pair.against.as_ref().filter(|_| !Outcome::gated(pair));
        for (at, warning) in pair.warnings.iter().enumerate() {
            if !pair.warning_is_new(at) {
                crate::log::outcome(format_args!(
                    "{}{}: warning: {}",
                    pair.name,
                    mark(against),
                    warning.sentence()
                ));
            }
        }
    }
    for line in outcome
        .checked
        .iter()
        .filter_map(unrendered_line)
        .chain(outcome.checked.iter().filter_map(old_board_line))
    {
        crate::log::outcome(line);
    }
    for name in &outcome.not_taken {
        crate::log::outcome(format_args!("{name}: {}", crate::capture::TAKES_FOCUS));
    }
    for (title, list) in [
        ("Boards with no shot (to build)", &outcome.lists.to_build),
        ("Shots with no board (to delete)", &outcome.lists.to_delete),
    ] {
        if !list.is_empty() {
            crate::log::outcome(format_args!("{title}:"));
            for name in list {
                crate::log::outcome(format_args!("  {name}"));
            }
        }
    }
    summarize(outcome);
}

fn names_of<'a>(pairs: impl Iterator<Item = &'a Name>) -> String {
    pairs.map(Name::to_string).collect::<Vec<_>>().join(", ")
}

/// Says plainly which pairs fail the run and which have findings that are
/// only listed.
fn summarize(outcome: &Outcome) {
    let failing: Vec<&Name> = outcome
        .failing()
        .map(|c| &c.name)
        .chain(outcome.failed.iter().map(|f| &f.name))
        .collect();
    let listed: Vec<&Name> = outcome
        .listed()
        .filter(|c| !matches!(c.against, Some(Against::Unrendered { .. } | Against::Base)))
        .map(|c| &c.name)
        .collect();
    let base_own: Vec<&Name> = outcome
        .listed()
        .filter(|c| c.against == Some(Against::Base))
        .map(|c| &c.name)
        .collect();
    if !failing.is_empty() {
        crate::log::note(format_args!(
            "{} pair(s) fail the run: {}",
            failing.len(),
            names_of(failing.iter().copied())
        ));
    }
    if !outcome.problems.is_empty() {
        crate::log::note(format_args!(
            "{} shot(s) with no board fail the run",
            outcome.problems.len()
        ));
    }
    if !listed.is_empty() {
        crate::log::note(format_args!(
            "{} pair(s) have findings that are only listed (the base has each of them too): {}",
            listed.len(),
            names_of(listed.iter().copied())
        ));
    }
    if !base_own.is_empty() {
        crate::log::note(format_args!(
            "{} pair(s) have findings that fail nothing, since this is the run of the merge base, which the branch's run compares with: {}",
            base_own.len(),
            names_of(base_own.iter().copied())
        ));
    }
    let unrendered: Vec<&Checked> = outcome.unrendered().collect();
    if !unrendered.is_empty() {
        crate::log::note(format_args!(
            "{} pair(s) the base never rendered, with {} finding(s) that fail nothing: {}",
            unrendered.len(),
            unrendered.iter().map(|c| c.findings.len()).sum::<usize>(),
            names_of(unrendered.iter().map(|c| &c.name))
        ));
    }
    if outcome.components.has_gaps() {
        crate::log::note(format_args!(
            "{} `builds shots components` lists them; they fail nothing",
            outcome.components.counts()
        ));
    }
    if outcome.passed() {
        crate::log::note(format_args!("no pair fails the run"));
    }
}

#[cfg(test)]
#[path = "verify_tests.rs"]
mod tests;
