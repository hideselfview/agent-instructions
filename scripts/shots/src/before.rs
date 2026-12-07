//! The run a run is compared with: another run's `findings.json`
//! (findings_file.rs), which `run --before` names. builds passes the file of
//! the run of a branch's merge base with origin/main, which it keeps, so a
//! branch's run fails only on the pairs it makes worse.
//!
//! A pair is worse when it has a finding or a warning that the before run's
//! findings or warnings of the scene do not cover (`Against::Worse`;
//! warnings.rs says which warning covers which). A region warning is judged
//! by its pixels instead: it is new when the shot differs from the board
//! where the before run's shot did not, unless its content only moved
//! (compare/regions.rs `differs_more`).
//! A moved or resized warning of an element that looks as it did in the before
//! run's shot is not new (compare.rs `unchanged`), however far each shot's
//! frame sits from the board's.
//! A finding or warning on an element the before run could not compare is no
//! new one, as below.
//!
//! The findings and warnings of a before run are of its shot against its
//! board. When the run has another board for a scene, the before run's shot is
//! compared with that board (verify.rs `against_on_this_board`), and the pair is judged by
//! what that comparison finds, in the same way. When the before run's report
//! keeps no picture of the shot, the pair is judged by what the before run
//! found on its own board, with each region by its outline, and the run says
//! so.
//!
//! A pair is new against the before run when that run did not check its
//! scene, never rendered when the before run tried its scene and the capture
//! wrote no usable shot of it (its `failed` list). A finding covers another when both are of one kind
//! about one element (its role and words), and for a state, about one aspect,
//! and the shot is at least as far from the board in it as in the other
//! (`Size`). Each before finding covers one finding of the pair. So a value
//! that moved closer to the board's is no new finding, and one that moved
//! away is.
//! A finding about a state, a reading order or a role of an element that the
//! before run reported as missing from the shot or extra in it is no new
//! finding: the before run could not compare that element, so the branch
//! that makes it match shows these findings for the first time. Each such
//! finding is judged alone, so the before run's report of the element
//! excuses every one of them. A new missing or extra finding is always new,
//! unless it names an element that the before run's board or shot (an extra
//! element's shot) did not hold at all: a row that its shot ended above, which
//! a branch brings into view, shows its findings for the first time.
//! A new pair has no run to compare with, and a pair the before run never
//! rendered has no picture to compare with, so the findings and warnings of
//! both are listed and fail nothing: a branch
//! can add a scene for a board before the screen matches it, and one that
//! makes a crashed scene render again can land.
//!
//! Findings made by another comparison version of the checker would not
//! compare, so a file whose `version` is not this checker's comparison version
//! is refused.

mod warnings;

use crate::compare::{Aspect, SinceBase};
use crate::findings_file::{Element, Level, Seen, What};
use crate::shots::Role;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Where a pair stands against the before run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Against {
    /// The run is the merge base's own (`run --base`): it compares with no
    /// run and fails no pair, since its findings are what the branch's run
    /// compares with.
    Base,
    /// The before run did not check the scene, so the pair's findings are its
    /// first observations: they fail nothing.
    New,
    /// The before run tried the scene and its capture wrote no usable shot,
    /// so the run has no picture of the pair to compare with. <why> is the
    /// before run's reason, as its `failed` list gives it.
    Unrendered { why: String },
    /// The pair has what the before run lacks for the scene: a finding
    /// (<findings>), or the warnings at <warnings>, positions in the pair's
    /// warnings. At least one of the two is there.
    Worse {
        findings: bool,
        warnings: Vec<usize>,
        /// Whether the pair was judged against what the before run found on
        /// another board, since that run keeps no picture of its shot.
        old_board: bool,
    },
    /// Every finding and warning of the pair is among the before run's for
    /// the scene. <old_board> is as `Worse` has it.
    Held { old_board: bool },
}

impl Against {
    /// This judgement, made against what the before run found on another
    /// board than the pair's.
    pub(crate) fn on_old_board(mut self) -> Self {
        if let Self::Worse { old_board, .. } | Self::Held { old_board } = &mut self {
            *old_board = true;
        }
        self
    }
}

/// The parts of a findings.json that the comparison reads. A scene the run
/// failed to capture is in `failed` and not in `scenes`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: String,
    /// The capture version, which a comparison leaves unread.
    #[serde(rename = "capture_version")]
    _capture_version: serde::de::IgnoredAny,
    commit: String,
    scenes: Vec<String>,
    /// The hash of each scene's board.
    boards: BTreeMap<String, String>,
    /// The elements each scene's board and shot held, which a finding on an
    /// element in neither is a first observation of.
    seen: BTreeMap<String, Seen>,
    /// The pairs' sizes and the components' preview rows, which the
    /// comparison leaves unread.
    failed: Vec<crate::findings_file::FailedScene>,
    #[serde(rename = "problems")]
    _problems: serde::de::IgnoredAny,
    /// The scenes that failed the run, which a comparison leaves unread.
    #[serde(rename = "failing")]
    _failing: serde::de::IgnoredAny,
    #[serde(rename = "sizes")]
    _sizes: serde::de::IgnoredAny,
    #[serde(rename = "components")]
    _components: serde::de::IgnoredAny,
    findings: Vec<Record>,
}

/// The parts of a record that the comparison reads: its kind and the fields
/// of its kind, and not its sentence or component.
#[derive(Deserialize)]
struct Record {
    scene: String,
    #[serde(flatten)]
    level: Level,
    #[serde(flatten)]
    what: What,
}

/// A before run: its commit, the scenes it checked and each scene's findings
/// and warnings.
#[derive(Debug)]
pub(crate) struct Before {
    commit: String,
    scenes: BTreeSet<String>,
    /// The scenes whose capture wrote no usable shot, each with why.
    failed: BTreeMap<String, String>,
    /// The elements each checked scene's board and shot held.
    seen: BTreeMap<String, Seen>,
    findings: BTreeMap<String, Vec<What>>,
    warnings: BTreeMap<String, Vec<What>>,
    /// Each checked scene's board hash and the report folder of the run that
    /// checked it, which holds the scene's shot.
    drawn: BTreeMap<String, (String, PathBuf)>,
}

/// What a before run's shot of one scene has against one board: what a pair
/// of the scene is judged against.
pub(crate) struct Compared<'a> {
    pub(crate) findings: &'a [What],
    pub(crate) warnings: &'a [What],
    /// The elements of the board and the shot; none when the run records none.
    pub(crate) seen: Option<&'a Seen>,
}

/// How far the shot is from the board in a finding. A difference between two
/// numbers (a slider's or progress bar's value) is measured; any other difference (an element
/// the shot lacks, a toggle that is off, a field's other text) is not, and
/// counts as farther than every measured one, so a measured finding never
/// covers it.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
enum Size {
    /// The distance between the board's number and the shot's.
    Measured(f64),
    Unmeasured,
}

impl What {
    /// Whether <self> and <other> are of one kind about one element, and for
    /// a state, about one aspect. A role difference is about the board's
    /// element, whatever role the shot reads it as. The record of a warning
    /// is the same as no finding.
    fn same_finding(&self, other: &What) -> bool {
        match (self, other) {
            (Self::Missing { element: a }, Self::Missing { element: b })
            | (Self::Extra { element: a }, Self::Extra { element: b })
            | (Self::OutOfOrder { element: a }, Self::OutOfOrder { element: b })
            | (Self::RoleDiffers { element: a, .. }, Self::RoleDiffers { element: b, .. }) => {
                a == b
            }
            (
                Self::StateDiffers {
                    element: a,
                    aspect: x,
                    ..
                },
                Self::StateDiffers {
                    element: b,
                    aspect: y,
                    ..
                },
            ) => a == b && x == y,
            _ => false,
        }
    }

    /// The element of a finding that compares an element the board and the
    /// shot both draw (state, reading order, role); none for the rest.
    fn compared_element(&self) -> Option<&Element> {
        match self {
            Self::OutOfOrder { element }
            | Self::RoleDiffers { element, .. }
            | Self::StateDiffers { element, .. } => Some(element),
            _ => None,
        }
    }

    /// Whether <self> names an element that the before run's comparison of
    /// the scene did not read: a board element for a finding of a missing
    /// element, a state, an order or a role, and a shot element for an extra
    /// one. The before run could not compare it, so <self> is its first
    /// observation.
    fn names_unseen(&self, seen: &Seen) -> bool {
        match self {
            Self::Missing { element }
            | Self::OutOfOrder { element }
            | Self::RoleDiffers { element, .. }
            | Self::StateDiffers { element, .. } => !seen.board.contains(element),
            Self::Extra { element } => !seen.shot.contains(element),
            _ => false,
        }
    }

    /// Whether <self>, a before run's finding, says the shot lacks the
    /// board's <element> or has it where the board does not.
    fn leaves_unmatched(&self, element: &Element) -> bool {
        matches!(self, Self::Missing { element: e } | Self::Extra { element: e } if e == element)
    }

    /// How far the shot is from the board in the finding.
    fn size(&self) -> Size {
        let number = |text: &str| text.parse::<f64>().ok().filter(|n| n.is_finite());
        match self {
            Self::StateDiffers {
                element:
                    Element {
                        role: Role::Slider | Role::Progress,
                        ..
                    },
                aspect: Aspect::Value,
                board,
                shot,
            } => match (number(board), number(shot)) {
                (Some(board), Some(shot)) => Size::Measured((shot - board).abs()),
                _ => Size::Unmeasured,
            },
            _ => Size::Unmeasured,
        }
    }

    /// Whether <self>, a before run's finding, covers <finding>: the same
    /// finding, with the shot at least as far from the board.
    fn covers(&self, finding: &What) -> bool {
        self.same_finding(finding) && finding.size() <= self.size()
    }
}

impl Before {
    /// The before run in <text>, the findings.json at <source>, which a
    /// checker of <version> must have written.
    pub(crate) fn parse(
        text: &str,
        source: impl AsRef<Path>,
        version: &str,
    ) -> Result<Self, String> {
        let report = source
            .as_ref()
            .parent()
            .ok_or_else(|| format!("{} is in no report folder", source.as_ref().display()))?;
        let source = source.as_ref().display();
        let file: File = serde_json::from_str(text)
            .map_err(|e| format!("{source} is not a shots run's findings.json: {e}"))?;
        if file.version != version {
            return Err(format!(
                "{source} holds the findings of shots checker version {}, and this is version {version}: a run compares only with a run of its own version",
                file.version
            ));
        }
        let mut findings: BTreeMap<String, Vec<What>> = BTreeMap::new();
        let mut warnings: BTreeMap<String, Vec<What>> = BTreeMap::new();
        for record in file.findings {
            let of_level = match record.level {
                Level::Finding => &mut findings,
                Level::Warning { .. } => &mut warnings,
            };
            of_level.entry(record.scene).or_default().push(record.what);
        }
        let drawn = file
            .boards
            .into_iter()
            .map(|(scene, hash)| (scene, (hash, report.to_path_buf())))
            .collect();
        Ok(Self {
            drawn,
            commit: file.commit,
            scenes: file.scenes.into_iter().collect(),
            failed: file
                .failed
                .into_iter()
                .map(|failed| (failed.scene, failed.error))
                .collect(),
            seen: file.seen,
            findings,
            warnings,
        })
    }

    /// The before run in the findings.json at <path>, which the checker of
    /// <version> must have written.
    pub(crate) fn load(path: &Path, version: &str) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        Self::parse(&text, path, version)
    }

    /// The before run that holds what each of <runs> holds, for a run that
    /// takes several prefixes, each of which has its own before run: a scene
    /// that two of them checked is the one the later run checked. Its commit
    /// is the first run's.
    pub(crate) fn merge(first: Before, others: Vec<Before>) -> Self {
        let mut merged = first;
        for run in others {
            merged.scenes.extend(run.scenes);
            merged.failed.extend(run.failed);
            merged.seen.extend(run.seen);
            merged.findings.extend(run.findings);
            merged.warnings.extend(run.warnings);
            merged.drawn.extend(run.drawn);
        }
        merged
    }

    /// The run of <commit> that checked no scene: every scene is new against
    /// it.
    pub(crate) fn empty(commit: &str) -> Self {
        Self {
            commit: commit.to_string(),
            scenes: BTreeSet::new(),
            failed: BTreeMap::new(),
            seen: BTreeMap::new(),
            findings: BTreeMap::new(),
            warnings: BTreeMap::new(),
            drawn: BTreeMap::new(),
        }
    }

    /// The hash of the board that the before run drew for <scene> and the
    /// report folder that holds its shot, when it checked the scene.
    pub(crate) fn drawn(&self, scene: &str) -> Option<(&str, &Path)> {
        self.drawn
            .get(scene)
            .map(|(hash, report)| (hash.as_str(), report.as_path()))
    }

    /// The commit the before run checked.
    pub(crate) fn commit(&self) -> &str {
        &self.commit
    }

    /// Where the pair of <scene>, whose findings are <findings> and whose
    /// warnings are <warnings>, stands against what the before run found on
    /// its own board. <since> is as `Compared::judge` takes it.
    pub(crate) fn against(
        &self,
        scene: &str,
        findings: &[What],
        warnings: &[What],
        since: Option<&SinceBase>,
    ) -> Against {
        if !self.scenes.contains(scene) {
            return match self.failed.get(scene) {
                Some(why) => Against::Unrendered { why: why.clone() },
                None => Against::New,
            };
        }
        Compared {
            findings: records_of(&self.findings, scene),
            warnings: records_of(&self.warnings, scene),
            seen: self.seen.get(scene),
        }
        .judge(findings, warnings, since)
    }
}

/// The records of <scene> in <records>, which lists no scene without one.
fn records_of<'a>(records: &'a BTreeMap<String, Vec<What>>, scene: &str) -> &'a [What] {
    records.get(scene).map_or(&[][..], Vec::as_slice)
}

impl Compared<'_> {
    /// Where a pair whose findings are <findings> and whose warnings are
    /// <warnings> stands against this. <since> says what the before run's
    /// shot says of the warnings, when the two shots were compared with one
    /// board; with none, a region is judged by its outline and a move by its
    /// distance from the board.
    pub(crate) fn judge(
        &self,
        findings: &[What],
        warnings: &[What],
        since: Option<&SinceBase>,
    ) -> Against {
        let findings = self.finds_new(findings);
        let warnings = self.new_warnings(warnings, since);
        if findings || !warnings.is_empty() {
            Against::Worse {
                findings,
                warnings,
                old_board: false,
            }
        } else {
            Against::Held { old_board: false }
        }
    }

    /// Whether <findings> hold one that is new. They take the before findings
    /// farthest first: a before finding that covers one finding covers every
    /// nearer one of the same element, so which of them it takes does not
    /// change the outcome.
    fn finds_new(&self, findings: &[What]) -> bool {
        let mut left: Vec<&What> = self.findings.iter().collect();
        let mut farthest_first: Vec<&What> = findings.iter().collect();
        farthest_first.sort_by(|a, b| b.size().partial_cmp(&a.size()).expect("sizes are finite"));
        for finding in farthest_first {
            match left.iter().position(|had| had.covers(finding)) {
                Some(at) => {
                    left.swap_remove(at);
                }
                None if finding
                    .compared_element()
                    .is_some_and(|element| self.left_unmatched(element)) => {}
                None if self.seen.is_some_and(|seen| finding.names_unseen(seen)) => {}
                None => return true,
            }
        }
        false
    }

    /// The positions in <warnings> of those that are new: no before warning
    /// covers them, and the before run could compare the element they name.
    /// <since> decides each region, and clears each move of an element that it
    /// says looks as it did.
    fn new_warnings(&self, warnings: &[What], since: Option<&SinceBase>) -> Vec<usize> {
        let mut new = warnings::uncovered(self.warnings, warnings);
        if let Some(since) = since {
            new.retain(|&at| {
                !matches!(warnings[at], What::Region { .. }) && !since.unchanged.contains(&at)
            });
            new.extend(&since.new_regions);
            new.sort_unstable();
        }
        new.retain(|&at| {
            !warnings[at].warned_element().is_some_and(|element| {
                self.left_unmatched(element)
                    || self.seen.is_some_and(|seen| !seen.board.contains(element))
            })
        });
        new
    }

    /// Whether the before run's shot lacks <element> or has it where the board
    /// does not.
    fn left_unmatched(&self, element: &Element) -> bool {
        self.findings
            .iter()
            .any(|before| before.leaves_unmatched(element))
    }
}

#[cfg(test)]
#[path = "before_tests.rs"]
mod tests;
