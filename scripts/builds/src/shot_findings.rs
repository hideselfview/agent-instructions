//! The findings of `--shots` runs: what builds reads from a shots run's
//! output to cache it in the shots cache (shots_cache.rs), and the commands that
//! print a cached run. A branch's run compares with its before run, the cached
//! run of its merge base with origin/main (`shots_cache::before_run`), so that
//! run is read from the cache and not built again, and an agent that wants a
//! commit's findings reads what an earlier run printed.
//!
//! A run is cached under the repo, the full commit id, the platform, the
//! environment it was made in (app_platform.rs), the prefix the run was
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

use crate::app_build;
use crate::app_timing::now;
use crate::fail;
use crate::fail::{Context, Fail, Result};
use crate::host::sh_quote;
use crate::lane::Lane;
use crate::output::note;
use crate::places::Places;
use crate::shot_causes;
use crate::shots_cache::{self, Cached, Key};
use crate::shots_compare_again::short;

/// The line the shots program's own output starts after: cargo's, for the
/// command it runs.
const PROGRAM_STARTS: &str = "Running `";

/// What a failing run prints when pairs fail it, as bae-shots words it: the
/// sign that the run made findings and did not die first.
const PAIRS_FAIL: &str = "fail the run";

/// What the shots program prints, after its own name (`bae-shots`, `builds
/// shots`), before the path of its report.
const REPORT_AT: &str = ": report at ";

/// The folder of the shots report <output> names (the folder that holds the
/// `index.html` its last `<program>: report at` line gives), if it does.
pub fn report_dir_in(output: &str) -> Option<String> {
    let line = output
        .lines()
        .rev()
        .find_map(|line| line.trim().split_once(REPORT_AT).map(|(_, path)| path))?;
    let dir = line.trim().strip_suffix("/index.html")?;
    (!dir.is_empty()).then(|| dir.to_string())
}

/// The files, relative to the report's folder, that the report page <html>
/// shows: each `src="..."` that is a plain relative path, and for each
/// pair's board and shot picture the element list beside it, which `builds
/// shots recheck` compares again.
pub fn report_files(html: &str) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    for part in html.split("src=\"").skip(1) {
        let Some((path, _)) = part.split_once('"') else {
            continue;
        };
        let plain = !path.is_empty()
            && !path.starts_with('/')
            && !path.contains(':')
            && !path.split('/').any(|piece| piece == "..");
        if plain && !files.iter().any(|known| known == path) {
            files.push(path.to_string());
            for picture in PAIR_PICTURES {
                if let Some(stem) = path.strip_suffix(picture) {
                    files.push(format!("{stem}{}.json", picture.trim_end_matches(".png")));
                }
            }
        }
    }
    files
}

/// The endings of the two pictures a report keeps for each pair.
const PAIR_PICTURES: [&str; 2] = [".board.png", ".shot.png"];

/// Copies the report in <from> (its `index.html`, the files that page shows
/// and its findings as records, when the shots program wrote them) into the
/// new folder <into>.
pub fn copy_report(from: &Path, into: &Path) -> Result<()> {
    let page = from.join("index.html");
    let html = std::fs::read_to_string(&page).context(|| format!("reading {}", page.display()))?;
    let copy = |name: &str| -> Result<()> {
        let to = into.join(name);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).context(|| format!("creating {}", parent.display()))?;
        }
        std::fs::copy(from.join(name), &to)
            .map(|_| ())
            .context(|| format!("copying {name} from {}", from.display()))
    };
    copy("index.html")?;
    for name in report_files(&html) {
        copy(&name)?;
    }
    if from.join(shot_causes::FILE).is_file() {
        copy(shot_causes::FILE)?;
    }
    Ok(())
}

/// The shell script that writes to its output a tar of the report in <dir>:
/// its `index.html`, <files> (the files the page shows) and its findings as
/// records when the folder has them. A copy from a host's checkout runs it
/// there.
pub fn report_copy_script(dir: &str, files: &[String]) -> String {
    let named: Vec<String> = std::iter::once("index.html")
        .chain(files.iter().map(String::as_str))
        .map(sh_quote)
        .collect();
    let records = sh_quote(shot_causes::FILE);
    format!(
        "cd {} && set -- {} && if [ -f {records} ]; then set -- \"$@\" {records}; fi && tar -chf - \"$@\"",
        sh_quote(dir),
        named.join(" ")
    )
}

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

/// What the shots program printed in <output>: the text after the line that
/// starts it, or all of it when no such line is there.
pub fn findings_of(output: &str) -> &str {
    let mut start = 0;
    for line in output.split_inclusive('\n') {
        let end = start + line.len();
        if line.trim_start().starts_with(PROGRAM_STARTS) {
            return &output[end..];
        }
        start = end;
    }
    output
}

/// What the shots program prints before the names of the pairs that fail the
/// run: `builds shots: 2 pair(s) fail the run: mac.a.b, mac.a.c`.
const FAILING_PAIRS: &str = "pair(s) fail the run: ";

/// The names of the shots that <line> of a shots run's output says fail the
/// run; None for any other line.
pub fn failing_shots(line: &str) -> Option<Vec<String>> {
    let (_, names) = line.split_once(FAILING_PAIRS)?;
    Some(
        names
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect(),
    )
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

/// What a failing run prints when the host kept it from taking a shot: the
/// Mac harness's words for a shot display it could not get and for another app
/// that kept the focus, and the lines that say Xcode or UI automation did not
/// start there.
const HOST_FAILURES: [&str; 6] = [
    "The renderer needs a shot display.",
    "The shot capture could not lease a display.",
    "kept the focus, so scene",
    "ScreenCaptureKit shares no shot display",
    crate::xcode::CANNOT_START,
    crate::ui_test_settings::AUTOMATION_TIMED_OUT,
];

/// Whether <line> of a shots run's output says the host kept it from taking a
/// shot.
pub fn is_host_failure(line: &str) -> bool {
    HOST_FAILURES.iter().any(|text| line.contains(text))
}

/// Whether a run that exited <exit> printed findings: it passed, or said that
/// pairs fail the run.
pub fn has_findings(exit: i64, findings: &str) -> bool {
    exit == 0 || findings.contains(PAIRS_FAIL)
}

/// The full id of the commit <git_ref> names in <repo>, read from the repo's
/// checkout on this Mac (app_remote.rs `local_source`).
pub fn commit_of(places: &Places, repo: &str, git_ref: &str) -> Result<String> {
    let (_, commit, _) = app_build::commit_and_config(places, repo, git_ref)?;
    Ok(commit)
}

/// The capture and comparison versions of the shots checker that the
/// findings.json in the report folder <folder> names.
pub fn versions_in(folder: &Path) -> Result<crate::shots_program::Versions> {
    #[derive(serde::Deserialize)]
    struct Named {
        capture_version: String,
        version: String,
    }
    let file = folder.join(shot_causes::FILE);
    let text = std::fs::read_to_string(&file).context(|| format!("reading {}", file.display()))?;
    let named: Named = serde_json::from_str(&text)
        .context(|| format!("{} names no shots checker versions", file.display()))?;
    Ok(crate::shots_program::Versions {
        capture: named.capture_version,
        comparison: named.version,
    })
}

/// Prints <cached>: a line to say which run it is, then its text.
pub fn print(cached: &Cached) {
    note_run(cached);
    crate::output::answer(&cached.findings);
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
/// Fails when the report holds none, naming the command that runs the shots
/// again for <git_ref>.
pub fn read_run(cached: &Cached, git_ref: &str) -> Result<shot_causes::Run> {
    match shot_causes::read(&cached.report()) {
        Ok(run) => Ok(run),
        Err(error) => fail!(
            "{}. The shots program writes its findings as records beside its report, which builds caches with the run; `{} --fresh` runs this one again",
            error.text(),
            how_to_make(
                &cached.key.repo,
                git_ref,
                cached.key.lane,
                &cached.key.prefix
            )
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

/// The command a missing run of <prefix> on <lane> is made with: the
/// lane's full set of shots for the prefix every shot of the lane starts
/// with.
pub fn how_to_make(repo: &str, git_ref: &str, lane: Lane, prefix: &str) -> String {
    if prefix == lane.all_shots_prefix() {
        format!(
            "builds app-build {repo} {git_ref} {} {}",
            app_build::ALL_SHOTS,
            lane.word()
        )
    } else {
        format!("builds app-build {repo} {git_ref} --shots {prefix}")
    }
}

/// The error for a commit that has no cached run of <prefix> on <lane> by this
/// builds' shots checker, naming the app-build command that makes one.
fn no_run(repo: &str, git_ref: &str, commit: &str, lane: Lane, prefix: &str) -> Fail {
    let versions = crate::shots_program::versions(lane.platform());
    Fail::Message(format!(
        "no run of {prefix} on {} is cached for {repo} at {} (shots program capture version {}, comparison version {}); `{}` makes one",
        lane.word(),
        &commit[..12.min(commit.len())],
        short(&versions.capture),
        short(&versions.comparison),
        how_to_make(repo, git_ref, lane, prefix)
    ))
}

/// The newest cached run of <prefix> on <lane> for <repo> at <git_ref> by this
/// builds' shots checker, made in any environment, which it marks used,
/// comparing again with the builds program <program> the run of another
/// comparison version when this one has none. Fails, naming the app-build
/// command that makes the run, when none is cached.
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
        None => Err(no_run(repo, git_ref, &commit, lane, prefix)),
    }
}

/// The run `builds shots findings` prints for <commit>: `cached_run`'s, or
/// when this builds' shots checker made none, the newest run any other
/// shots checker made, with the findings it stored. Fails, naming the
/// app-build command that makes a run, when none is cached.
fn printable_run(
    places: &Places,
    repo: &str,
    git_ref: &str,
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
        None => Err(no_run(repo, git_ref, commit, lane, prefix)),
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
    let cached = printable_run(places, repo, git_ref, &commit, lane, prefix, &program)?;
    if let Some(said) = older_program_note(&cached) {
        note(said);
    }
    let mut run = read_run(&cached, git_ref)?;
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
