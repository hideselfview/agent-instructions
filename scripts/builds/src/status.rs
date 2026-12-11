//! `builds status`: every worktree of every project's repos, as git lists them
//! (checkout.rs `project_checkouts`), each with the Bazel output base that is
//! its build folder; every entry on the volume, with size and last write;
//! build output in the temporary folders; and whether Spotlight indexes the
//! build root (spotlight.rs). `--json` prints the worktrees and the volume's
//! free space.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Serialize;

use crate::checkout::{Checkout, absolute_link_target, file_name, parallel_map};
use crate::claim::Claim;
use crate::fail;
use crate::fail::Result;
use crate::free_worktrees::Retiring;
use crate::host::{Host, Ssh};
use crate::manifest::SHARED_CACHES;
use crate::places::{DiskSpace, FLOOR_IDLE_MINUTES, MACOS_ENTRIES};
use crate::prune::derived_data;
use crate::temp_builds::temp_build_folders;
use crate::text::{glob_names, human, last_write, tilde};
use crate::tool::{Tool, volume_space};

/// What status leaves out at the volume's root: macOS's own entries and
/// the daemon's folder.
fn left_out(name: &str) -> bool {
    MACOS_ENTRIES.contains(&name)
        || name == ".builds-daemon"
        || name == ".trash.lock"
        || name == crate::process::FOLDER
        || name == shots::CHROME_SLOTS_FOLDER
}

/// Is <path> a folder the trash is being emptied through?
fn is_emptying(path: &std::path::Path) -> bool {
    path.file_name().is_some_and(|name| {
        name.to_string_lossy()
            .starts_with(crate::places::EMPTYING_PREFIX)
    })
}

fn relative(tool: &Tool, path: &Path) -> String {
    path.strip_prefix(&tool.places.root)
        .unwrap_or(path)
        .display()
        .to_string()
}

fn unknown_line(tool: &Tool, path: &Path) -> Result<String> {
    Ok(format!(
        "{}  {}  UNKNOWN: builds made nothing here",
        relative(tool, path),
        human(tool.measure(path)?.kib)
    ))
}

/// The lines of the worktree <checkout>: where it is, its branch and claim,
/// and <base>, its build folder. <retiring> says whether the next cleanup
/// deletes that folder.
fn checkout_lines(
    tool: &Tool,
    retiring: &Retiring,
    checkout: &Checkout,
    base: Option<&Path>,
    out: &mut Vec<String>,
) -> Result<()> {
    let mut state = checkout.branch()?.unwrap_or_else(|| "detached".to_string());
    let claim = Claim::read(&checkout.claim_file())?;
    if let Some(claim) = &claim {
        state += &format!(
            ", claimed by {} since {}",
            claim.who,
            crate::text::local_minute(claim.since)
        );
    }
    out.push(format!(
        "{}/{}  {}  [{state}]",
        checkout.repo(),
        checkout.name(),
        checkout.top.display()
    ));
    if let Some(claim) = &claim {
        match (claim.state(), claim.note_text()) {
            (Some(state), note) => out.push(format!(
                "    note ({}): {}",
                state.replace('-', " "),
                note.unwrap_or("")
            )),
            (None, Some(note)) => out.push(format!("    note: {note}")),
            (None, None) => {}
        }
    }
    match base {
        Some(base) => output_base_line(tool, retiring, base, &checkout.top, out)?,
        None => out.push("    no build folder".to_string()),
    }
    Ok(())
}

/// The line of Bazel's output base <base>, the build folder of the checkout at
/// <top>: its size, its last write and, when the next cleanup deletes it, why.
fn output_base_line(
    tool: &Tool,
    retiring: &Retiring,
    base: &Path,
    top: &Path,
    out: &mut Vec<String>,
) -> Result<()> {
    let measured = tool.measure(base)?;
    let state = match crate::bazel_outputs::finished(retiring, top)? {
        Some(crate::bazel_outputs::Finished::Gone) => "  [checkout gone: prune deletes it]",
        Some(crate::bazel_outputs::Finished::Free(_)) => "  [free: prune deletes it]",
        None => "",
    };
    out.push(format!(
        "    {:<34} {:>8}  last write {}{state}",
        relative(tool, base),
        human(measured.kib),
        last_write(measured.newest)
    ));
    Ok(())
}

/// Where Xcode puts DerivedData by default, as <system>'s `defaults` reads
/// it.
fn xcode_derived_data(system: &crate::system::System) -> Option<String> {
    let output = system
        .command(crate::system::Program::Defaults)
        .ok()?
        .args(["read", "com.apple.dt.Xcode", "IDECustomDerivedDataLocation"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if output.status.success() && !text.is_empty() {
        Some(text)
    } else {
        None
    }
}

fn derived_data_lines(tool: &Tool, out: &mut Vec<String>) -> Result<()> {
    let dir = tool.places.derived_data();
    let (measured, entries) = derived_data(tool)?;
    let newest = entries.last().map(|entry| entry.newest).unwrap_or(0);
    out.push(format!(
        "{:<38} {:>8}           last write {}",
        "DerivedData (Xcode's default)",
        human(measured.kib),
        last_write(Some(newest))
    ));
    for entry in &entries {
        out.push(format!(
            "    {:<34} {:>8}           last write {}",
            file_name(&entry.path),
            human(entry.kib),
            last_write(Some(entry.newest))
        ));
    }
    let xcode = xcode_derived_data(&tool.system);
    if xcode.as_deref() != Some(dir.to_string_lossy().as_ref()) {
        out.push(format!(
            "    Xcode's default DerivedData is {}, not this: run agent-instructions' install.sh",
            xcode.unwrap_or_else(|| "~/Library/Developer/Xcode/DerivedData".to_string())
        ));
    }
    Ok(())
}

fn caches_lines(tool: &Tool, out: &mut Vec<String>) -> Result<()> {
    let caches = tool.places.caches();
    let home = &tool.places.home;
    out.push("caches  (shared by every checkout)".to_string());
    for cache in SHARED_CACHES {
        let dir = caches.join(cache.name);
        let sized = |size: &str| format!("{size:>8}         ");
        if !dir.is_dir() {
            out.push(format!(
                "    {:<34} {}  (no folder: run agent-instructions' install.sh)",
                cache.name,
                sized("-")
            ));
        } else {
            let measured = tool.measure(&dir)?;
            out.push(format!(
                "    {:<34} {}  last write {}  (the floor deletes its entries)",
                cache.name,
                sized(&human(measured.kib)),
                last_write(measured.newest)
            ));
        }
        let Some(link) = cache.link_path(home) else {
            continue;
        };
        let shown = tilde(&link, home);
        if link.is_symlink() {
            if absolute_link_target(&link)? != dir {
                out.push(format!(
                    "      {shown} points elsewhere: {}",
                    std::fs::read_link(&link)
                        .map(|t| t.display().to_string())
                        .unwrap_or_default()
                ));
            }
        } else if link.exists() {
            out.push(format!("      {shown} is a real directory, not a link here: run agent-instructions' install.sh"));
        } else {
            out.push(format!(
                "      {shown} is missing: run agent-instructions' install.sh"
            ));
        }
    }
    for name in glob_names(&caches)? {
        let name = name.to_string_lossy();
        if !SHARED_CACHES.iter().any(|cache| cache.name == name) {
            out.push(unknown_line(tool, &caches.join(name.as_ref()))?);
        }
    }
    Ok(())
}

/// The lines for each of Bazel's output bases whose checkout is none of
/// <listed>, the worktrees status lists, with that checkout.
fn other_output_base_lines(
    tool: &Tool,
    retiring: &Retiring,
    listed: &[Checkout],
    out: &mut Vec<String>,
) -> Result<()> {
    for base in crate::bazel_outputs::list(&tool.places)? {
        if listed.iter().any(|checkout| checkout.top == base.checkout) {
            continue;
        }
        out.push(format!("  {}", base.checkout.display()));
        output_base_line(tool, retiring, &base.path, &base.checkout, out)?;
    }
    Ok(())
}

/// The lines for the folder of the shots runs (shots_cache.rs) at <dir>: each
/// repo's folder, with its size against its cap and its last write.
fn shots_lines(tool: &Tool, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    out.push("shots  (the shots runs and board pictures of each repo)".to_string());
    for name in glob_names(dir)? {
        out.push(capped_line(
            tool,
            &dir.join(&name),
            &format!("    {}", name.to_string_lossy()),
            crate::shots_cache::CAP_KIB,
        )?);
    }
    Ok(())
}

/// The line for the capped store (capped_store.rs) at <dir>, which <what>
/// names: its size against <cap_kib> and its last write.
fn capped_line(tool: &Tool, dir: &Path, what: &str, cap_kib: u64) -> Result<String> {
    let measured = tool.measure(dir)?;
    let over = if measured.kib > cap_kib {
        "OVER CAP: prune deletes the units least recently used"
    } else {
        ""
    };
    Ok(format!(
        "{:<38} {:>8} / {:<6}  last write {}  {over}",
        what,
        human(measured.kib),
        human(cap_kib),
        last_write(measured.newest)
    ))
}

/// The lines for the volume's DerivedData and caches folders when they are
/// missing: <derived_data> and <caches> say whether each is there, and <host>
/// whether this Mac is a host (`Places::is_host`). `builds install`, which
/// install.sh runs, makes both on the Mac that sends jobs. A host gets its
/// `builds` from that Mac's install and never runs install.sh: each tool there
/// keeps its cache in its own folder.
fn missing_folder_lines(derived_data: bool, caches: bool, host: bool) -> Vec<String> {
    let mut lines = Vec::new();
    if !derived_data {
        lines.push(if host {
            "DerivedData  (none on a host: install.sh makes it only on the Mac that sends jobs)"
        } else {
            "DerivedData  (no folder: run agent-instructions' install.sh)"
        });
    }
    if !caches {
        lines.push(if host {
            "caches  (none on a host: each tool keeps its cache in its own folder)"
        } else {
            "caches  (no folder: run agent-instructions' install.sh)"
        });
    }
    lines.into_iter().map(str::to_string).collect()
}

/// `volume: 52Gi free of 460Gi`, as `df -h` says them.
fn volume_line(root: &Path) -> Result<String> {
    let output = Command::new("df")
        .arg("-h")
        .arg(root)
        .output()
        .map_err(|error| fail::Fail::Message(format!("running df: {error}")))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let Some(fields) = text
        .lines()
        .nth(1)
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
    else {
        fail!("df -h {} printed {text:?}", root.display());
    };
    if fields.len() < 4 {
        fail!("df -h {} printed {text:?}", root.display());
    }
    Ok(format!("volume: {} free of {}", fields[3], fields[1]))
}

/// Whether <args>, the arguments of `builds status`, ask for the JSON
/// listing without build folders: it lists the worktrees and measures no
/// folder.
fn is_folderless_json(args: &crate::args::Args) -> bool {
    args.switch("no-folders")
}

/// `builds status [--json [--no-folders]]`.
pub fn cmd_status(tool: &mut Tool, ssh: &Ssh, args: &crate::args::Args) -> Result<()> {
    if args.switch("json") {
        return print_json(tool, !is_folderless_json(args));
    }
    tool.places.require_volume()?;
    let checkouts = tool.checkouts()?;
    let bases = crate::bazel_outputs::by_checkout(&tool.places)?;
    let retiring = Retiring::read(tool, &checkouts)?;
    let temps = temp_build_folders(&tool.places)?;
    let mut ahead: Vec<PathBuf> = bases.values().cloned().collect();
    ahead.extend(temps.iter().cloned());
    for name in glob_names(&tool.places.root)? {
        if !left_out(&name.to_string_lossy()) {
            ahead.push(tool.places.root.join(name));
        }
    }
    for name in glob_names(&tool.places.derived_data())? {
        ahead.push(tool.places.derived_data().join(name));
    }
    for name in glob_names(&tool.places.caches())? {
        ahead.push(tool.places.caches().join(name));
    }
    tool.measure_ahead(ahead)?;
    let mut out = Vec::new();
    for checkout in &checkouts {
        let base = bases.get(&checkout.top).map(PathBuf::as_path);
        checkout_lines(tool, &retiring, checkout, base, &mut out)?;
    }
    for name in glob_names(&tool.places.root)? {
        let entry = tool.places.root.join(&name);
        if left_out(&name.to_string_lossy()) {
            continue;
        }
        if (entry == tool.places.trash() || is_emptying(&entry)) && entry.is_dir() {
            // An emptier may remove the folder between the listing and here.
            let holds_any = match std::fs::read_dir(&entry) {
                Ok(mut listing) => listing.next().is_some(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => fail!("listing {}: {error}", entry.display()),
            };
            if holds_any {
                out.push(format!(
                    "{}  {}  (deletions finishing in the background)",
                    name.to_string_lossy(),
                    human(tool.measure(&entry)?.kib)
                ));
            }
        } else if entry == tool.places.derived_data() && entry.is_dir() {
            derived_data_lines(tool, &mut out)?;
        } else if entry == tool.places.caches() && entry.is_dir() {
            caches_lines(tool, &mut out)?;
        } else if entry == crate::shots_cache::root(&tool.places) && entry.is_dir() {
            shots_lines(tool, &entry, &mut out)?;
        } else if entry == crate::review::texts::root(&tool.places) && entry.is_dir() {
            out.push(capped_line(
                tool,
                &entry,
                "review-texts (the reviews' texts)",
                crate::review::texts::CAP_KIB,
            )?);
        } else if entry == crate::web_picture::root(&tool.places) && entry.is_dir() {
            out.push(capped_line(
                tool,
                &entry,
                "web-pictures (web pages' pictures)",
                crate::web_picture::CAP_KIB,
            )?);
        } else if entry == tool.places.root.join(crate::simulator::DATA_FOLDER) && entry.is_dir() {
            out.push(format!(
                "{:<38} {:>8}",
                "simulators (iOS simulator devices' data)",
                human(tool.measure(&entry)?.kib)
            ));
        } else if entry == crate::nativelink_service::root(&tool.places) && entry.is_dir() {
            out.push(format!(
                "{:<38} {:>8}",
                "nativelink (the NativeLink service)",
                human(tool.measure(&entry)?.kib)
            ));
        } else if entry == tool.places.root.join(crate::bazel_outputs::FOLDER) && entry.is_dir() {
            out.push(format!(
                "{:<38} {:>8}",
                "bazel (Bazel's output bases and caches)",
                human(tool.measure(&entry)?.kib)
            ));
            other_output_base_lines(tool, &retiring, &checkouts, &mut out)?;
        } else if entry == tool.places.agents() && entry.is_dir() {
            let measured = tool.measure(&entry)?;
            out.push(format!(
                "{:<38} {:>8}  last write {}",
                "agents (each agent's log and scratch)",
                human(measured.kib),
                last_write(measured.newest)
            ));
        } else {
            out.push(unknown_line(tool, &entry)?);
        }
    }
    for folder in &temps {
        let measured = tool.measure(folder)?;
        let state = if tool.written_within(&measured, FLOOR_IDLE_MINUTES) {
            format!("written in the last {FLOOR_IDLE_MINUTES}m")
        } else {
            "prune deletes it".to_string()
        };
        out.push(format!(
            "temp build output  {}  {}  last write {}  ({state})",
            folder.display(),
            human(measured.kib),
            last_write(measured.newest)
        ));
    }
    let is_host = tool.places.is_host()?;
    out.extend(missing_folder_lines(
        tool.places.derived_data().is_dir(),
        tool.places.caches().is_dir(),
        is_host,
    ));
    out.push(crate::spotlight::status_line(
        crate::spotlight::read(&tool.places, ssh, &Host::local()),
        is_host,
    ));
    out.push(volume_line(&tool.places.root)?);
    for line in out {
        crate::output::answer_line(line);
    }
    Ok(())
}

// ── JSON ───────────────────────────────────────────────────────────────────

#[derive(Serialize)]
pub struct StatusJson {
    pub root: String,
    pub volume: VolumeJson,
    pub repos: Vec<RepoJson>,
}

#[derive(Serialize)]
pub struct VolumeJson {
    #[serde(flatten)]
    pub disk: DiskSpace,
    pub size_kib: u64,
}

#[derive(Serialize)]
pub struct RepoJson {
    pub name: String,
    pub checkouts: Vec<CheckoutJson>,
}

#[derive(Serialize)]
pub struct CheckoutJson {
    pub name: String,
    pub path: String,
    pub main: bool,
    pub branch: Option<String>,
    pub claim: Option<Claim>,
    /// Its Bazel output base, null before its first build; left out where the
    /// listing reads no folder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_folder: Option<Option<BuildFolderJson>>,
}

#[derive(Serialize)]
pub struct BuildFolderJson {
    pub path: String,
    pub kib: u64,
    pub last_write: Option<i64>,
}

fn checkout_json(
    tool: &Tool,
    checkout: &Checkout,
    bases: Option<&HashMap<PathBuf, PathBuf>>,
) -> Result<CheckoutJson> {
    let build_folder = match bases {
        Some(bases) => Some(match bases.get(&checkout.top) {
            Some(base) => {
                let measured = tool.measure(base)?;
                Some(BuildFolderJson {
                    path: base.display().to_string(),
                    kib: measured.kib,
                    last_write: measured.newest,
                })
            }
            None => None,
        }),
        None => None,
    };
    Ok(CheckoutJson {
        name: checkout.name(),
        path: checkout.top.display().to_string(),
        main: checkout.is_main(),
        branch: checkout.branch()?,
        claim: Claim::read(&checkout.claim_file())?,
        build_folder,
    })
}

/// The projects' repos, each with its worktrees in the order status lists
/// them, and the volume's free space against the floors.
pub fn status_json(tool: &mut Tool, with_folders: bool) -> Result<StatusJson> {
    tool.places.require_volume()?;
    let checkouts = tool.checkouts()?;
    let bases = if with_folders {
        let bases = crate::bazel_outputs::by_checkout(&tool.places)?;
        tool.measure_ahead(bases.values().cloned().collect())?;
        Some(bases)
    } else {
        None
    };
    let space = volume_space(&tool.places.root)?;
    let json = parallel_map(&checkouts, |checkout| {
        checkout_json(tool, checkout, bases.as_ref())
    });
    let mut repos: Vec<RepoJson> = Vec::new();
    for (checkout, json) in checkouts.iter().zip(json) {
        let name = checkout.repo();
        if repos.last().is_none_or(|repo| repo.name != name) {
            repos.push(RepoJson {
                name,
                checkouts: Vec::new(),
            });
        }
        repos
            .last_mut()
            .expect("pushed above")
            .checkouts
            .push(json?);
    }
    Ok(StatusJson {
        root: tool.places.root.display().to_string(),
        volume: VolumeJson {
            disk: tool.rules.disk_space(space.free_kib),
            size_kib: space.size_kib,
        },
        repos,
    })
}

fn print_json(tool: &mut Tool, with_folders: bool) -> Result<()> {
    let status = status_json(tool, with_folders)?;
    crate::output::answer_line(serde_json::to_string(&status).expect("status serializes"));
    Ok(())
}

#[cfg(test)]
#[path = "status_tests.rs"]
mod tests;
