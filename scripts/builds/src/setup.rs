//! `builds setup`: links a checkout's build paths into its build root,
//! bounds what builds left behind and keeps the free-space floor, then
//! installs the Rust toolchain the checkout pins (rust_toolchain.rs), runs
//! the checkout's `prepare` programs, installs the Lean toolchains its Lean
//! packages pin (lean.rs) and puts the builds of its tools in place
//! (built_tools.rs).
//!
//! Each path the repo's `.build-dirs` lists is a symlink in the checkout to
//! the same path under the checkout's build root (target ->
//! /Volumes/Builds/bae/main/target). The path a tool sees never changes:
//! cargo, xcodebuild, Gradle, dotnet and lake always write through
//! <checkout>/<path>, so sccache keys and cargo fingerprints stay valid however
//! often the folder behind the link is deleted and recreated. Two checkouts
//! never share a folder, so their builds never wait on each other's locks.
//!
//! Each link is a file of the checkout's working tree that git must never see
//! as new. The repo's .gitignore lists the paths its own .build-dirs names,
//! but a checkout that main set up keeps main's links when it moves to an
//! older commit, whose .gitignore lacks the paths main added since: every
//! check of a clean tree would then refuse it. So setup lists each path it
//! links, the build folders and the tools' links, in the repo's shared
//! info/exclude, which git reads in every worktree at every commit.

use std::path::{Path, PathBuf};

use crate::checkout::{Checkout, Root, absolute_link_target, worktrees_of};
use crate::evict::{Evicted, Recreate, Removal};
use crate::fail;
use crate::fail::{Context, Result};
use crate::host::Ssh;
use crate::manifest::{MANIFEST, build_dirs, has_manifest};
use crate::output::note;
use crate::places::Places;
use crate::roots::delete;
use crate::tool::Tool;

/// May <checkout> delete <folder>, the folder its link points at today?
/// Never a folder inside another live checkout's build root. A folder from an
/// older layout that another checkout's link also points at is the main
/// checkout's to delete; a side checkout leaves it and starts its own.
fn may_delete(tool: &Tool, folder: &Path, checkout: &Checkout) -> Result<bool> {
    let repo_dir = tool.places.root.join(checkout.repo());
    if let Ok(inside) = folder.strip_prefix(&repo_dir) {
        let mut parts = inside.components();
        if let (Some(owner), Some(_)) = (parts.next(), parts.next()) {
            let owner_root = repo_dir.join(owner);
            if let Some(root) = Root::read(&tool.places, &owner_root)?
                && root.top != checkout.top
                && root.live.is_some()
            {
                return Ok(false);
            }
        }
    }
    if checkout.is_main() {
        return Ok(true);
    }
    let manifest = build_dirs(&checkout.top)?;
    for worktree in worktrees_of(&checkout.top)? {
        if worktree == checkout.top {
            continue;
        }
        for entry in &manifest {
            let link = worktree.join(&entry.path);
            if link.is_symlink() && absolute_link_target(&link)? == folder {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Makes <link> a symlink to <dest> and makes sure <dest> exists. A folder at
/// any other place — behind a link to an older location (when may_delete says
/// it is this checkout's), or a real directory a tool left before the link
/// existed — is deleted, never moved: Xcode's DerivedData records its own
/// absolute path, so a moved one fails to find its packages. The next build
/// refills <dest>, cargo mostly from sccache.
fn place(tool: &Tool, link: &Path, dest: &Path, checkout: &Checkout) -> Result<()> {
    let shown = link
        .strip_prefix(&checkout.top)
        .unwrap_or(link)
        .display()
        .to_string();
    if link.is_symlink() {
        let current = absolute_link_target(link)?;
        if current != dest {
            if current.is_dir() && may_delete(tool, &current, checkout)? {
                if delete(tool, &current, Recreate::No, Removal::Background)? == Evicted::InUse {
                    fail!(
                        "a build is using {}; run builds setup again once it ends",
                        current.display()
                    );
                }
                note(format!(
                    "deleted {}, a folder from an older layout",
                    current.display()
                ));
            }
            replace_link(dest, link)?;
            note(format!("linked {shown} -> {}", dest.display()));
        }
    } else if link.exists() {
        if delete(tool, link, Recreate::No, Removal::Background)? == Evicted::InUse {
            fail!("a build is using {shown}; run builds setup again once it ends");
        }
        note(format!(
            "deleted {shown}, a real directory; it builds into {} now",
            dest.display()
        ));
        replace_link(dest, link)?;
        note(format!("linked {shown} -> {}", dest.display()));
    } else {
        if let Some(parent) = link.parent() {
            std::fs::create_dir_all(parent).context(|| format!("creating {}", parent.display()))?;
        }
        replace_link(dest, link)?;
        note(format!("linked {shown} -> {}", dest.display()));
    }
    // A link whose folder was deleted breaks every tool that writes through
    // it (cargo os error 20, xcodebuild rc 74, Gradle's file hash cache,
    // dotnet MSB3021, lake error 17); recreating the folder is all any of
    // them need.
    std::fs::create_dir_all(dest).context(|| format!("creating {}", dest.display()))
}

/// Points <link> at <dest>, replacing whatever link is there in one rename,
/// so no tool ever finds the path missing.
pub fn replace_link(dest: &Path, link: &Path) -> Result<()> {
    let name = link
        .file_name()
        .expect("a link has a name")
        .to_string_lossy();
    let staged: PathBuf = link.with_file_name(format!(
        ".{name}.builds-link.{}",
        crate::text::staged_suffix()
    ));
    std::os::unix::fs::symlink(dest, &staged)
        .context(|| format!("linking {}", staged.display()))?;
    std::fs::rename(&staged, link).context(|| format!("linking {}", link.display()))
}

/// Whether setup prepares the checkout for its builds: runs its `prepare`
/// programs, installs its Lean toolchains, puts its tools' builds in place
/// and copies them to the hosts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prepare {
    Yes,
    /// For a host's job that a pre-commit hook check started: a hook
    /// installs, fetches and builds nothing.
    No,
}

/// `builds setup [--no-prepare] [<checkout>]`.
pub fn cmd_setup(tool: &Tool, ssh: &Ssh, args: &crate::args::Args) -> Result<()> {
    let prepare = if args.switch("no-prepare") {
        Prepare::No
    } else {
        Prepare::Yes
    };
    let arg = match args.positional() {
        [] => ".",
        [arg] => arg.as_str(),
        _ => fail!("{}", crate::command::Command::Setup.usage_text()),
    };
    setup_with(tool, ssh, &Checkout::find(arg)?, prepare)
}

/// Sets <checkout> up and prepares it (`Prepare::Yes`).
pub fn setup(tool: &Tool, ssh: &Ssh, checkout: &Checkout) -> Result<()> {
    setup_with(tool, ssh, checkout, Prepare::Yes)
}

/// Links each path <checkout>'s manifest lists to the same path under <root>.
fn link_build_dirs(tool: &Tool, root: &Path, checkout: &Checkout) -> Result<()> {
    for entry in build_dirs(&checkout.top)? {
        place(
            tool,
            &checkout.top.join(&entry.path),
            &root.join(&entry.path),
            checkout,
        )?;
        if entry.path == "target"
            && let Some(dir) = std::env::var_os("CARGO_TARGET_DIR").filter(|dir| !dir.is_empty())
        {
            note(format!(
                "CARGO_TARGET_DIR={} overrides {}/target for cargo run here",
                dir.to_string_lossy(),
                checkout.top.display()
            ));
        }
    }
    Ok(())
}

/// The gitignore pattern that matches exactly the checkout path <path>.
fn exclude_pattern(path: &str) -> String {
    let mut pattern = String::from("/");
    for character in path.chars() {
        if matches!(character, '\\' | '*' | '?' | '[' | '!' | '#' | ' ') {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    pattern
}

/// Adds each link path <checkout>'s manifest declares to the repo's shared
/// info/exclude, unless it is there already. Each missing line goes in with
/// one appending write, so two setups at once lose no line; one may write a
/// line twice, which git reads as once.
fn exclude_links(checkout: &Checkout) -> Result<()> {
    let mut paths: Vec<String> = build_dirs(&checkout.top)?
        .into_iter()
        .map(|entry| entry.path)
        .collect();
    paths.extend(
        crate::manifest::built_tools(&checkout.top)?
            .into_iter()
            .map(|line| line.link),
    );
    let file = PathBuf::from(
        crate::git::text(
            &checkout.top,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "info/exclude",
            ],
        )?
        .trim(),
    );
    let current = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => fail!("reading {}: {error}", file.display()),
    };
    let present: std::collections::BTreeSet<&str> = current.lines().collect();
    let mut missing = String::new();
    for path in paths {
        let pattern = exclude_pattern(&path);
        if !present.contains(pattern.as_str()) && !missing.lines().any(|line| line == pattern) {
            missing.push_str(&pattern);
            missing.push('\n');
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    if !current.is_empty() && !current.ends_with('\n') {
        missing.insert(0, '\n');
    }
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder).context(|| format!("creating {}", folder.display()))?;
    }
    use std::io::Write;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
        .and_then(|mut opened| opened.write_all(missing.as_bytes()))
        .context(|| format!("adding the checkout's build links to {}", file.display()))
}

pub fn setup_with(tool: &Tool, ssh: &Ssh, checkout: &Checkout, prepare: Prepare) -> Result<()> {
    if !has_manifest(&checkout.top) {
        note(format!(
            "{} has no {MANIFEST}; nothing to link",
            checkout.top.display()
        ));
        return Ok(());
    }
    tool.places.require_volume()?;
    checkout.require_repo_name(&tool.places)?;
    let root = crate::roots::make(tool, checkout)?;
    exclude_links(checkout)?;
    link_build_dirs(tool, &root, checkout)?;
    // A folder that is empty (new, or emptied by the cleanup) starts from a
    // warm sibling's, as the next build there would otherwise compile every
    // crate sccache cannot serve.
    crate::warm::fill_empty(tool, checkout)?;
    // Setup deletes nothing: the cleanup service does (cleanup.rs).
    crate::cleanup::require_room(tool)?;
    if prepare == Prepare::No {
        return Ok(());
    }
    // Last, so what they install or build lands after the floor is kept.
    crate::rust_toolchain::ensure_in(&tool.places, ssh.system(), &checkout.top, &checkout.top)?;
    self::prepare(&tool.places, &checkout.top)?;
    crate::lean::ensure(&tool.places, &checkout.top)?;
    let env = |name: &str| std::env::var_os(name);
    crate::built_tools::ensure_all(
        &tool.places,
        ssh,
        &checkout.top,
        &crate::built_tools::Cores {
            checkout,
            env: &env,
        },
    )?;
    crate::built_tools::send_to_hosts(&tool.places, ssh, &checkout.top)
}

/// Before an app build's first step in <dir>, a folder of <checkout>:
/// installs the toolchain the checkout pins when this Mac lacks it
/// (rust_toolchain.rs), runs its `prepare` programs (`prepare`) and puts each
/// tool its manifest declares in place (`built_tools::ensure_all`), unless
/// this process runs inside a tool's own build (`BUILDS_TOOL_WORK` set),
/// which holds the lock the tool's key needs.
pub fn prepare_checkout(places: &Places, ssh: &Ssh, checkout: &Checkout, dir: &Path) -> Result<()> {
    crate::rust_toolchain::ensure_in(places, ssh.system(), &checkout.top, dir)?;
    prepare(places, &checkout.top)?;
    let env = |name: &str| std::env::var_os(name);
    if env(crate::built_tools::WORK_VARIABLE).is_none() {
        crate::built_tools::ensure_all(
            places,
            ssh,
            &checkout.top,
            &crate::built_tools::Cores {
                checkout,
                env: &env,
            },
        )?;
    }
    Ok(())
}

/// Runs each program the `prepare` lines of <top>'s manifest name, in its
/// top folder, its output on stderr: each puts in place what the checkout's
/// builds need beyond their folders and finishes at once when that is in
/// place. Each runs holding the pinned toolchain's prepare lock, since a
/// program may add components to it (rust_toolchain.rs). Setup runs them,
/// and so does an app build before its first step (`prepare_checkout`). The
/// first that fails stops the rest and fails, naming it.
pub fn prepare(places: &Places, top: &Path) -> Result<()> {
    let programs = crate::manifest::prepare_programs(top)?;
    if programs.is_empty() {
        return Ok(());
    }
    let toolchain = crate::rust_toolchain::in_checkout(top, top)?;
    let preparing = crate::rust_toolchain::preparing(places, toolchain.as_ref())?;
    for program in programs {
        let path = top.join(&program);
        let mut command = std::process::Command::new(&path);
        // A builds that a hook check runs has git's variables for the
        // commit's index, which would point the program's git commands there.
        crate::checkout::without_git_variables(&mut command)?;
        preparing.pass_to(&mut command);
        let status = command
            .current_dir(top)
            .stdin(std::process::Stdio::null())
            .stdout(crate::output::stderr_for_child()?)
            .status()
            .context(|| format!("running {}", path.display()))?;
        if !status.success() {
            fail!("{program}, which {MANIFEST} names to prepare the checkout, failed ({status})");
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "setup_tests.rs"]
mod tests;
