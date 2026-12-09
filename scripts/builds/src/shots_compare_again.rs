//! Compares a cached shots run's pictures again, so a change to the shots
//! checker's comparison makes no run take its shots or draw its boards again.
//!
//! builds keys a cached run by the environment it was made in, the checker's
//! capture version and, under it, its comparison version (shots_cache.rs).
//! When a run of a commit is cached in an environment under the capture
//! version this builds is built with, and under another comparison version
//! only, the run's report holds the pictures and element lists that the
//! capture made. `builds shots recheck` of this program
//! (scripts/shots/src/recheck.rs) compares them again, and the result is
//! cached as the run of this builds' comparison version in the same
//! environment: the run's findings come from the pictures with no app build.
//! A run whose capture version is another one is no source: the capture side
//! changed, and the run takes its shots again. A run made in another
//! environment is no source either: its pictures are another environment's.
//!
//! A run made this way holds the pictures of its source (hard links, since the
//! cache folder is one volume), the findings the comparison made as
//! findings.json, and a text that says so. It holds no report page, and no
//! verdict against the base run: the findings are all the pairs make.

use std::path::Path;

use crate::fail;
use crate::fail::{Context, Result};
use crate::lane::Lane;
use crate::output::note;
use crate::places::Places;
use crate::shot_causes;
use crate::shots_cache::{self, Cached, Key};
use crate::shots_check_program;
use crate::shots_program::versions;

/// The files of a report that hold findings, which the comparison makes again
/// and so a run made from another run does not take over.
const FINDINGS_FILES: [&str; 2] = [REPORT_PAGE, shot_causes::FILE];

/// The report's page, which shows the run's findings.
const REPORT_PAGE: &str = "index.html";

/// The run cached under <key>, or the run that comparing again, with the
/// builds program <program>, the cached run of another comparison version
/// makes, when <key>'s capture version has one. None when neither exists.
pub fn lookup(places: &Places, key: &Key, program: &Path) -> Result<Option<Cached>> {
    match shots_cache::lookup(places, key)? {
        Some(cached) => Ok(Some(cached)),
        None => compare_again(places, key, program),
    }
}

/// The newest cached run of <commit>'s <prefix> on <lane> made in any
/// environment (`lookup` of each environment's key), marking it used: a read
/// of a commit's own run, which says the environment the run was made in.
/// None when no environment has one.
pub fn lookup_newest(
    places: &Places,
    repo: &str,
    commit: &str,
    lane: Lane,
    prefix: &str,
    program: &Path,
) -> Result<Option<Cached>> {
    let mut newest: Option<Cached> = None;
    for environment in shots_cache::environments(places, repo, commit, lane)? {
        let versions = versions(lane.platform());
        let key = Key::new(repo, commit, lane, &environment, prefix, versions);
        if let Some(cached) = lookup(places, &key, program)?
            && newest
                .as_ref()
                .is_none_or(|known| cached.recorded_at() > known.recorded_at())
        {
            newest = Some(cached);
        }
    }
    Ok(newest)
}

/// The run a branch's run of <prefix> on <lane> compares with
/// (`shots_cache::covering_run_used`): a run made in <environment>, the branch run's
/// own, made by comparing again with the builds program <program> the cached
/// run of another comparison version when this version has none. A run made
/// in another environment is neither a before run nor a source to compare
/// again. When no one run covers <prefix>, and the runs of narrower prefixes
/// together tried every shot that <declared> says <commit> declares under it,
/// builds saves them as the run of <prefix> (shots_compose.rs).
#[allow(clippy::too_many_arguments)]
pub fn before_run(
    places: &Places,
    repo: &str,
    commit: &str,
    lane: Lane,
    environment: &str,
    prefix: &str,
    program: &Path,
    declared: &mut dyn FnMut() -> Result<Vec<String>>,
) -> Result<Option<Cached>> {
    let made = shots_cache::Made::In(environment);
    let versions = versions(lane.platform());
    let found = shots_cache::covering_run_used(places, repo, commit, lane, made, prefix, versions)?;
    if found.is_some() {
        return Ok(found);
    }
    for key in shots_cache::covering_keys(places, repo, commit, lane, made, prefix, versions)? {
        compare_again(places, &key, program)?;
    }
    // Another writer can publish while these comparisons run. Choose from
    // the current cache, including runs that writer placed.
    if let Some(found) =
        shots_cache::covering_run_used(places, repo, commit, lane, made, prefix, versions)?
    {
        return Ok(Some(found));
    }
    let key = Key::new(repo, commit, lane, environment, prefix, versions);
    for part in shots_cache::narrower_keys(places, &key)? {
        lookup(places, &part, program)?;
    }
    crate::shots_compose::compose(places, &key, declared)
}

/// Compares again the newest cached run that has <key>'s commit, lane, prefix
/// and capture version and another comparison version, then caches the
/// result under <key>. None when no such run is cached.
fn compare_again(places: &Places, key: &Key, program: &Path) -> Result<Option<Cached>> {
    let Some(source) = shots_cache::other_comparisons(places, key)?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    let again = shots_check_program::recheck(places, program, &source)?;
    let (findings, passed) = findings_from(&source, &again, key)?;
    let header = format!(
        "builds shots: compared again from the run of comparison version {} with the pictures of capture version {}; it has no report page and no verdict against the base run",
        short(&source.key.versions.comparison),
        short(&key.versions.capture),
    );
    // The status is the checker's own verdict on the run (`Outcome::passed`),
    // which `builds shots recheck` prints: with no base run, every finding
    // fails the run.
    let cached = cache_made_run(
        places,
        key,
        &[&source],
        None,
        &findings,
        &header,
        |staging, text| staging.finish_recheck(&source, passed, text),
    )?;
    note(format!(
        "compared the pictures of the cached run of {} {} {} again with comparison version {}: no app build and no shot",
        &key.commit[..key.commit.len().min(12)],
        key.lane.word(),
        key.prefix,
        short(&key.versions.comparison)
    ));
    Ok(Some(cached))
}

/// Caches as the run of <key> a run made from the cached runs <sources>, with
/// no app build: its report links their pictures and holds <findings> as its
/// findings.json, and its text is <header> over what the findings say. Where
/// two sources hold a picture of one name, the run keeps the earlier
/// source's. <finish> says how the run ended.
pub(crate) fn cache_made_run(
    places: &Places,
    key: &Key,
    sources: &[&Cached],
    page: Option<&Cached>,
    findings: &str,
    header: &str,
    finish: impl FnOnce(shots_cache::Staging, &str) -> Result<Cached>,
) -> Result<Cached> {
    let run = shot_causes::parse(findings)?;
    let staging = shots_cache::stage(places, key)?;
    let report = staging.report();
    for (at, source) in sources.iter().enumerate() {
        // The first source fills a folder that does not exist yet.
        let after_another = at > 0;
        link_folder(&source.report(), &report, true, after_another)?;
    }
    if let Some(page) = page {
        let from = page.report().join(REPORT_PAGE);
        let to = report.join(REPORT_PAGE);
        std::fs::hard_link(&from, &to)
            .context(|| format!("linking {} to {}", from.display(), to.display()))?;
    }
    let file = report.join(shot_causes::FILE);
    std::fs::write(&file, findings).context(|| format!("writing {}", file.display()))?;
    finish(staging, &format!("{header}\n{}", shot_causes::text(&run)))
}

/// The first 12 characters of a commit id or a shots program version.
pub fn short(version: &str) -> &str {
    &version[..version.len().min(12)]
}

/// The findings.json of the run made from <source>: its own file, with the
/// comparison version, the findings and the elements read that <again>, what `builds shots
/// recheck` printed, holds, and whether the checker's verdict on the run is
/// that nothing fails. Fails when <again> is not of <key>'s versions: the
/// program that compared is not the one that keys <key>.
fn findings_from(source: &Cached, again: &str, key: &Key) -> Result<(String, bool)> {
    let parse = |text: &str, what: &str| -> Result<serde_json::Value> {
        serde_json::from_str(text).context(|| format!("reading {what}"))
    };
    let mut file = parse(
        &std::fs::read_to_string(source.findings_json())
            .context(|| format!("reading {}", source.findings_json().display()))?,
        "the findings.json of the cached run",
    )?;
    let again = parse(again, "what `builds shots recheck` printed")?;
    if again["version"] != key.versions.comparison
        || again["capture_version"] != key.versions.capture
    {
        fail!(
            "`builds shots recheck` made findings of comparison version {} over capture version {}, and the run to cache is of {} over {}",
            again["version"],
            again["capture_version"],
            key.versions.comparison,
            key.versions.capture
        );
    }
    // What the comparison makes: the findings, and the elements it read for
    // them. The rest of the file records the pictures and stays.
    file["version"] = again["version"].clone();
    file["findings"] = again["findings"].clone();
    if !again["seen"].is_object() {
        fail!("`builds shots recheck` printed no elements read (`seen`) for the run");
    }
    file["seen"] = again["seen"].clone();
    if !again["failing"].is_array() {
        fail!("`builds shots recheck` printed no failing scenes (`failing`) for the run");
    }
    file["failing"] = again["failing"].clone();
    let Some(passed) = again["passed"].as_bool() else {
        fail!("`builds shots recheck` printed no verdict (`passed`) on the run");
    };
    Ok((file.to_string(), passed))
}

/// Hard-links the files of the folder <from> to <into>, and those of its
/// folders; <top> says <from> is a report's own folder, whose findings files
/// (`FINDINGS_FILES`) it leaves out. A file <into> already holds fails the
/// link, unless <after_another> says another report filled <into> first: then
/// that report's file stays, and builds says which one it left out.
fn link_folder(from: &Path, into: &Path, top: bool, after_another: bool) -> Result<()> {
    std::fs::create_dir_all(into).context(|| format!("creating {}", into.display()))?;
    let entries = std::fs::read_dir(from).context(|| format!("listing {}", from.display()))?;
    for entry in entries {
        let entry = entry.context(|| format!("listing {}", from.display()))?;
        let name = entry.file_name();
        let (source, target) = (entry.path(), into.join(&name));
        if source.is_dir() {
            link_folder(&source, &target, false, after_another)?;
        } else if !(top && FINDINGS_FILES.contains(&name.to_string_lossy().as_ref())) {
            match std::fs::hard_link(&source, &target) {
                Ok(()) => {}
                Err(error)
                    if after_another && error.kind() == std::io::ErrorKind::AlreadyExists =>
                {
                    note(format!(
                        "left out {}: the run keeps the picture of that name from a newer run",
                        source.display()
                    ));
                }
                Err(error) => fail!(
                    "linking {} to {}: {error}",
                    source.display(),
                    target.display()
                ),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "shots_compare_again_tests.rs"]
mod tests;
