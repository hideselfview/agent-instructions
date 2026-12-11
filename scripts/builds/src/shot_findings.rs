//! The findings of `--shots` runs: what builds reads from a shots run's
//! output to cache it in the shots cache (shots_cache.rs), and the commands that
//! print a cached run. A branch's run compares with its before run, the cached
//! run of its merge base with origin/main (`shots_cache::before_run`), so that
//! run is read from the cache and not built again, and an agent that wants a
//! commit's findings reads what an earlier run printed.
//!
//! A run is cached under the repo, the full commit id, the platform, the
//! environment it was made in (shots_environment.rs), the prefix the run was
//! given and the two versions of the shots checker (`versions` in
//! shots_program.rs: hashes of the platform's capture sources and of the
//! comparison sources, which each
//! run's findings.json names). A run by another capture version has another
//! key. A run of the same capture version and another comparison version is
//! compared again with this builds' comparison instead of taken again
//! (shots_compare_again.rs), and builds caches no run whose findings.json
//! names other versions than its own.
//!
//! A run is cached when the shots command exits 0, or exits another status
//! after printing that pairs fail the run; a command that died on an error
//! (a build that failed, a simulator that did not start) has no findings and
//! caches nothing, and neither has a failed run that says the host kept it
//! from taking a shot (`is_host_failure`). What is cached is what the shots program printed, from the
//! line that starts it (cargo's `Running` line) to the end, whole.
//!
//! The run's report and pictures are cached with the findings, so the next run
//! in the same tree (which rewrites the tree's `shots/` folder)
//! cannot take them. When the shots program prints `<its name>: report at
//! <folder>/index.html`, the run copies that `index.html`, the files it names
//! (`img/...`) and the findings as records (`findings.json`, which
//! shot_causes.rs reads) from the checkout, or from a host's checkout, into
//! the run's folder in the cache. The run prints the local path of the report
//! when it ends, and `builds shots findings` prints it again.
//!
//! `builds shots findings <repo> <ref> <platform> <prefix>` prints the newest
//! cached run of the commit made in any environment, with the environment it
//! was made in, and with `--by-cause` its findings grouped by cause, from the records
//! its report holds (shot_causes.rs). It marks a finding unconfirmed when
//! another cached run of the scene with the same board and app code lacks it
//! (shot_unconfirmed.rs). When this builds' shots program made
//! no run of the commit, it prints the newest run another program version
//! made, with the findings that run stored, and says which versions made
//! them (`shots_cache::lookup_older_program`). `builds app-build <repo> <ref>
//! --shots <prefix>` (or, in its lane form, `--shots <platform> <prefix>` with
//! no build step) prints it too, in place of taking the lane's lock, unless
//! the command has `--fresh`. A run of
//! a platform's full set of shots (`--all-shots <platform>`) is cached under the
//! prefix every shot of the platform starts with (`mac.`).

use std::path::Path;

use crate::app_timing::now;
use crate::fail;
use crate::fail::{Fail, Result};
use crate::git::short;
use crate::lane::Lane;
use crate::output::note;
use crate::places::Places;
use crate::shot_causes;
use crate::shots_cache::{self, Cached, Key};

/// Says where <cached>'s report is, when the run cached one.
pub fn note_report(cached: &Cached) {
    note_report_of(cached, &cached.key.prefix);
}

/// Says where <cached>'s report page is, as the report of <prefixes>, the
/// prefixes of the one run that the page shows.
pub fn note_report_of(cached: &Cached, prefixes: &str) {
    let page = cached.report().join("index.html");
    if page.exists() {
        note(format!("shots report for {prefixes}: {}", page.display()));
    }
}

/// What the shots program prints after the count of the pairs the base never
/// rendered: `builds shots: 2 pair(s) the base never rendered, with 3
/// finding(s) that fail nothing: mac.a.b, mac.a.c`.
const UNRENDERED_PAIRS: &str = "pair(s) the base never rendered, with ";

/// Whether <line> of a shots run's output is the one that says the base never
/// rendered some of its pairs.
pub fn says_unrendered(line: &str) -> bool {
    line.contains(UNRENDERED_PAIRS)
}

/// The full id of the commit <git_ref> names in <repo>, read from the repo's
/// checkout on this Mac (checkout.rs `local_source`).
pub fn commit_of(places: &Places, repo: &str, git_ref: &str) -> Result<String> {
    let source = crate::checkout::fetched_local_source(places, repo)?;
    let commit = crate::git::resolve(&source, git_ref)?;
    Ok(commit)
}

/// Says on stderr which run <cached> is: its commit, lane and prefix, how old
/// it is, the shots program's comparison version and the exit status.
fn note_run(cached: &Cached) {
    let Key {
        repo,
        commit,
        lane,
        environment,
        prefix,
        versions,
    } = &cached.key;
    note(format!(
        "{repo} {} {} {prefix}: findings of a run made in environment {environment} that ended {} ago (shots program version {}), which exited {}",
        &commit[..commit.len().min(12)],
        lane.word(),
        age(now() - cached.recorded_at()),
        short(&versions.comparison),
        cached.exit_code()
    ));
}

/// The records of <cached>'s report, never the build log the run stored.
/// Fails when the report holds none.
pub fn read_run(cached: &Cached) -> Result<shot_causes::Run> {
    match shot_causes::read(&cached.report()) {
        Ok(run) => Ok(run),
        Err(error) => fail!(
            "{}. The shots program writes its findings as records beside its report, which builds caches with the run",
            error.text(),
        ),
    }
}

fn age(seconds: i64) -> String {
    match seconds.max(0) {
        s if s < 120 => format!("{s}s"),
        s if s < 7200 => format!("{}m", s / 60),
        s if s < 172_800 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// The error for a commit that has no cached run of <prefix> on <lane> by this
/// builds' shots checker.
fn no_run(repo: &str, commit: &str, lane: Lane, prefix: &str) -> Fail {
    let versions = crate::shots_program::versions(lane.platform());
    Fail::Message(format!(
        "no run of {prefix} on {} is cached for {repo} at {} (shots program capture version {}, comparison version {}), and builds runs no app build to make one",
        lane.word(),
        &commit[..12.min(commit.len())],
        short(&versions.capture),
        short(&versions.comparison),
    ))
}

/// The newest cached run of <prefix> on <lane> for <repo> at <git_ref> by this
/// builds' shots checker, made in any environment, which it marks used,
/// comparing again with the builds program <program> the run of another
/// comparison version when this one has none. Fails when none is cached.
pub fn cached_run(
    places: &Places,
    repo: &str,
    git_ref: &str,
    lane: Lane,
    prefix: &str,
    program: &Path,
) -> Result<Cached> {
    let commit = commit_of(places, repo, git_ref)?;
    match crate::shots_compare_again::lookup_newest(places, repo, &commit, lane, prefix, program)? {
        Some(cached) => Ok(cached),
        None => Err(no_run(repo, &commit, lane, prefix)),
    }
}

/// The run `builds shots findings` prints for <commit>: `cached_run`'s, or
/// when this builds' shots checker made none, the newest run any other
/// shots checker made, with the findings it stored. Fails when none is
/// cached.
fn printable_run(
    places: &Places,
    repo: &str,
    commit: &str,
    lane: Lane,
    prefix: &str,
    program: &Path,
) -> Result<Cached> {
    if let Some(cached) =
        crate::shots_compare_again::lookup_newest(places, repo, commit, lane, prefix, program)?
    {
        return Ok(cached);
    }
    match shots_cache::lookup_older_program(places, repo, commit, lane, prefix)? {
        Some(cached) => Ok(cached),
        None => Err(no_run(repo, commit, lane, prefix)),
    }
}

/// What to tell the reader of <cached>, when a shots checker other than this
/// builds' made it: which versions made its findings.
fn older_program_note(cached: &Cached) -> Option<String> {
    let versions = &cached.key.versions;
    let mine = crate::shots_program::versions(cached.key.lane.platform());
    (versions != mine).then(|| {
        format!(
            "no run of this builds' shots program (capture version {}, comparison version {}) is cached, so these are the findings the older shots program stored: capture version {}, comparison version {}",
            short(&mine.capture),
            short(&mine.comparison),
            short(&versions.capture),
            short(&versions.comparison)
        )
    })
}

/// `builds shots findings`, given the arguments after `findings`.
pub fn cmd_findings(places: &Places, args: &crate::args::Args) -> Result<()> {
    let grouped = args.switch("by-cause");
    let [repo, git_ref, lane, prefix] = args.positional() else {
        fail!(
            "{}",
            crate::command::Command::Shots(crate::command::shots::Findings).usage_text()
        );
    };
    let lane = crate::repo_lanes::parse(places, repo, lane)?;
    let program = crate::this_program()?;
    let commit = commit_of(places, repo, git_ref)?;
    let cached = printable_run(places, repo, &commit, lane, prefix, &program)?;
    if let Some(said) = older_program_note(&cached) {
        note(said);
    }
    let mut run = read_run(&cached)?;
    crate::shot_unconfirmed::mark(places, &cached, &mut run)?;
    let text = if grouped {
        shot_causes::text(&run)
    } else {
        shot_causes::lines(&run)
    };
    note_run(&cached);
    crate::output::answer(text);
    note_report(&cached);
    Ok(())
}

#[cfg(test)]
#[path = "shot_findings_tests.rs"]
mod tests;
