//! The Bazel targets that changed files reach: the hook, landing, app builds
//! and shots pick what to build and test with them, and `builds affected`
//! prints them.
//!
//! A changed file's label is its package's `//<package>:<path from the
//! package>` (`labels_of`), and a deleted file's is its package's `:all`.
//! `affected` asks `bazel query` for the targets that depend on those labels
//! (`rdeps`), through bazel.rs. A file that no target reads is no target
//! itself, so query reports "no such target" for its label; with
//! `--keep_going` builds keeps the other answers and lists such files as read
//! by no target, which is no failure.

use std::path::{Path, PathBuf};

use crate::bazel::{Download, Invocation, Purpose, Verb};
use crate::fail;
use crate::fail::{Context, Result};
use crate::reservations::Priority;

/// The files Bazel ignores under <top>: the folders its `.bazelignore`
/// names, relative to <top>.
fn ignored(top: &Path) -> Result<Vec<String>> {
    let file = top.join(".bazelignore");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if crate::fail::gone(&error) => return Ok(Vec::new()),
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    Ok(text
        .lines()
        .map(|line| line.trim().trim_end_matches('/'))
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect())
}

/// Whether <folder>, relative to the workspace's top, is a package: it holds
/// a BUILD.bazel or BUILD file.
fn is_package(top: &Path, folder: &str) -> bool {
    ["BUILD.bazel", "BUILD"]
        .iter()
        .any(|name| top.join(folder).join(name).is_file())
}

/// The label of each of <paths>, relative to <top>, the top of a Bazel
/// workspace, in order and each once: `//<package>:<path from the package>`
/// for a file that exists, with the package the nearest folder at or above
/// it that holds a BUILD.bazel or BUILD file, and `//<package>:all` for a
/// file that does not. A path under a folder that `.bazelignore` names, or in
/// no package, has no label.
pub fn labels_of(top: &Path, paths: &[String]) -> Result<Vec<String>> {
    let ignored = ignored(top)?;
    let mut labels: Vec<String> = Vec::new();
    for path in paths {
        let path = path.trim_start_matches("./");
        let under = |folder: &String| path == folder || path.starts_with(&format!("{folder}/"));
        if ignored.iter().any(under) {
            continue;
        }
        let mut folder = Path::new(path).parent();
        let package = loop {
            let Some(at) = folder else { break None };
            let text = at.to_string_lossy();
            if is_package(top, &text) {
                break Some(text.into_owned());
            }
            folder = at.parent();
        };
        let Some(package) = package else { continue };
        let label = if top.join(path).exists() {
            let inside = match package.as_str() {
                "" => path,
                package => &path[package.len() + 1..],
            };
            format!("//{package}:{inside}")
        } else {
            format!("//{package}:all")
        };
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    Ok(labels)
}

/// What a query of changed files' targets found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    /// The targets, in query's order.
    pub targets: Vec<String>,
    /// The labels of the files that no target reads.
    pub read_by_none: Vec<String>,
}

/// `set(...)` of <labels>, each quoted for the query language.
fn set_of(labels: &[String]) -> String {
    let quoted: Vec<String> = labels.iter().map(|label| format!("\"{label}\"")).collect();
    format!("set({})", quoted.join(" "))
}

/// The query of the targets that depend on <labels>, within <depth> steps of
/// them when it is given.
pub fn rdeps(labels: &[String], depth: Option<u32>) -> String {
    match depth {
        Some(depth) => format!("rdeps(//..., {}, {depth})", set_of(labels)),
        None => format!("rdeps(//..., {})", set_of(labels)),
    }
}

/// The query of the tests tagged `check` among the targets that depend on
/// <labels>.
pub fn checks_query(labels: &[String]) -> String {
    format!(
        r#"attr(tags, "[\[ ]check[,\]]", tests({}))"#,
        rdeps(labels, None)
    )
}

/// The query of the rules among the targets within one step of <labels>:
/// those whose own sources or data name a changed file.
pub fn owners_query(labels: &[String]) -> String {
    format!("kind(rule, {})", rdeps(labels, Some(1)))
}

/// The targets that depend on <labels>, within <depth> steps when it is
/// given, without <labels> themselves.
pub fn affected(
    top: &Path,
    labels: &[String],
    depth: Option<u32>,
    purpose: Purpose,
) -> Result<Found> {
    query(top, labels, &rdeps(labels, depth), purpose)
}

/// The tests tagged `check` among every target that depends on <labels>.
pub fn checks(top: &Path, labels: &[String], purpose: Purpose) -> Result<Found> {
    query(top, labels, &checks_query(labels), purpose)
}

/// The rules among the targets within one step of <labels>.
pub fn owners(top: &Path, labels: &[String], purpose: Purpose) -> Result<Found> {
    query(top, labels, &owners_query(labels), purpose)
}

/// Runs <expression>, a query over <labels>, in <top> with `--keep_going`,
/// and reads its answer (`found`).
fn query(top: &Path, labels: &[String], expression: &str, purpose: Purpose) -> Result<Found> {
    if labels.is_empty() {
        return Ok(Found::default());
    }
    let invocation = Invocation {
        checkout: top.to_path_buf(),
        verb: Verb::Query,
        args: vec![
            "--keep_going".to_string(),
            "--output=label".to_string(),
            expression.to_string(),
        ],
        priority: Priority::Normal,
        purpose,
        download: Download::Reports,
    };
    let (outcome, kept) = crate::bazel::output(&invocation)?;
    // 3: the query ran with --keep_going, and some labels named no target.
    if !matches!(outcome.code, 0 | 3) {
        fail!(
            "bazel query {expression} failed (exit {}):\n{}",
            outcome.code,
            kept.stderr.trim_end()
        );
    }
    Ok(found(labels, &kept.stdout, &kept.stderr))
}

/// What a query over <labels> printed on <stdout> and <stderr>, read: the
/// targets but <labels>, and the file labels that query named no target for.
pub fn found(labels: &[String], stdout: &str, stderr: &str) -> Found {
    let targets = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !labels.iter().any(|label| label == line))
        .map(str::to_string)
        .collect();
    let read_by_none = labels
        .iter()
        .filter(|label| {
            stderr
                .lines()
                .any(|line| line.contains("no such target") && line.contains(&format!("'{label}'")))
        })
        .cloned()
        .collect();
    Found {
        targets,
        read_by_none,
    }
}

/// `builds affected [--checks | --owners | --depth N] <path>...`: prints the
/// targets that the files at <path>, relative to the working folder, reach,
/// one a line, and names on stderr each file that no target reads.
pub fn cmd_affected(args: &crate::args::Args) -> Result<()> {
    let dir = crate::args::current_dir()?;
    let top = PathBuf::from(crate::git::text(&dir, &["rev-parse", "--show-toplevel"])?.trim());
    let prefix = crate::git::text(&dir, &["rev-parse", "--show-prefix"])?;
    let paths: Vec<String> = args
        .positional()
        .iter()
        .map(|path| format!("{}{path}", prefix.trim()))
        .collect();
    let labels = labels_of(&top, &paths)?;
    let purpose = Purpose::Agent;
    let found = match (
        args.switch("checks"),
        args.switch("owners"),
        args.value("depth")?,
    ) {
        (true, false, None) => checks(&top, &labels, purpose)?,
        (false, true, None) => owners(&top, &labels, purpose)?,
        (false, false, depth) => {
            let depth = depth
                .map(|depth| depth.parse::<u32>())
                .transpose()
                .context(|| "reading --depth".to_string())?;
            affected(&top, &labels, depth, purpose)?
        }
        _ => fail!("{}", crate::command::Command::Affected.usage_text()),
    };
    for label in &found.read_by_none {
        crate::output::note(format!("read by no target: {label}"));
    }
    for target in &found.targets {
        crate::output::answer_line(target);
    }
    Ok(())
}

#[cfg(test)]
#[path = "affected_tests.rs"]
mod tests;
