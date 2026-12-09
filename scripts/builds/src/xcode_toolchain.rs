//! The toolchain that makes every compile and link of an xcodebuild take a
//! core token.
//!
//! Xcode starts `swiftc`, `swift-frontend`, `clang` and `ld` from the folder
//! of the toolchain it builds with. builds keeps, in the folder Xcode searches
//! for the person's toolchains, one toolchain that mirrors the Xcode's own:
//! each of its tools is a link to the real one, except those four, which are
//! scripts that run the real tool under `builds token`. The build settings
//! select it with `TOOLCHAINS` (xcode_cache.rs). Settings that name wrappers
//! (`SWIFT_EXEC`, `CC`, `LD`) instead make Xcode drop explicit modules,
//! because its check that libclang matches the compiler fails for any `CC`
//! other than the toolchain's own (measured on Xcode 27.2), and a toolchain
//! named by a path is ignored: Xcode finds only toolchains in the folders it
//! searches.
//!
//! A tool started inside a wrapped tool takes no second token: the clang that
//! links starts ld, and one token covers both. A compile that Xcode's cache
//! answers starts no tool and takes no token, and neither does a run that
//! only asks a tool for its version (`PROBES`).

use std::path::{Path, PathBuf};

use crate::fail::{Context, Result};
use crate::places::Places;

/// The toolchain's identifier, the value of `TOOLCHAINS`.
pub const IDENTIFIER: &str = "fm.bae.builds.tokens";

/// The toolchain's folder name.
const FOLDER: &str = "BuildsTokens.xctoolchain";

/// The tools of a toolchain that run under a token.
pub const WRAPPED: [&str; 4] = ["swiftc", "swift-frontend", "clang", "ld"];

/// The environment variable that a wrapper sets for the tool it starts, so
/// that a wrapped tool inside it takes no token of its own: a process that
/// holds a token and waits for another could never finish when every token
/// is held by such a process.
pub const HELD: &str = "BUILDS_TOKEN_HELD";

/// The file in the toolchain that says what it was made from.
const STAMP: &str = "builds-stamp";

/// The folder Xcode searches for the person's toolchains.
fn toolchains_dir(places: &Places) -> PathBuf {
    places.home.join("Library/Developer/Toolchains")
}

/// The toolchain's folder.
pub fn folder(places: &Places) -> PathBuf {
    toolchains_dir(places).join(FOLDER)
}

/// What the toolchain is made from: the Xcode's version text <xcode>, and
/// the wrappers, which name the Xcode's own toolchain folder <real> and the
/// `builds` <builds> they run. A toolchain whose stamp differs is made again.
fn stamp(real: &Path, xcode: &str, builds: &Path) -> String {
    let wrappers: String = WRAPPED
        .iter()
        .map(|tool| wrapper(real, builds, tool))
        .collect();
    format!("{}\n{wrappers}", xcode.trim())
}

/// The arguments of a tool's run that only asks the tool for its version,
/// as Xcode's build service does of each tool before it builds (`ld -v`,
/// `ld -version_details`): a run whose one argument is one of these does no
/// work, and takes no token.
const PROBES: [&str; 4] = ["-v", "-version", "--version", "-version_details"];

/// The wrapper script for <tool> of the toolchain <real>.
fn wrapper(real: &Path, builds: &Path, tool: &str) -> String {
    let tool = crate::host::sh_quote(&real.join("usr/bin").join(tool).to_string_lossy());
    let builds = crate::host::sh_quote(&builds.to_string_lossy());
    let probes = PROBES
        .iter()
        .map(|probe| format!("1:{probe}"))
        .collect::<Vec<_>>()
        .join("|");
    format!(
        "#!/bin/sh\n\
         # Made by builds (xcode_toolchain.rs): runs the tool under a core token.\n\
         if [ -n \"${HELD}\" ]; then exec {tool} \"$@\"; fi\n\
         case \"$#:$1\" in {probes}) exec {tool} \"$@\";; esac\n\
         {HELD}=1 exec {builds} token -- {tool} \"$@\"\n"
    )
}

/// Makes the toolchain for the Xcode toolchain <real> (the one that has
/// `usr/bin/clang`), whose `xcodebuild -version` text is <xcode>, with
/// wrappers that run <builds>, unless it exists as that stamp says. Returns
/// its folder. A toolchain made for another Xcode is replaced. Several
/// builds on one Mac start Xcode steps at once and may all find the toolchain
/// stale, so a process makes it only while it holds the lock `lock_path`:
/// the first makes it, and each one that waited finds its stamp.
pub fn ensure(places: &Places, real: &Path, xcode: &str, builds: &Path) -> Result<PathBuf> {
    let made = folder(places);
    let stamp = stamp(real, xcode, builds);
    let stamped = |dir: &Path| {
        std::fs::read_to_string(dir.join(STAMP)).ok().as_deref() == Some(stamp.as_str())
    };
    if stamped(&made) {
        return Ok(made);
    }
    let lock = lock_path(places);
    std::fs::create_dir_all(&places.root)
        .context(|| format!("creating {}", places.root.display()))?;
    let _lock = crate::flock::lock_creating(&lock, libc::LOCK_EX)?;
    if stamped(&made) {
        return Ok(made);
    }
    let parent = toolchains_dir(places);
    std::fs::create_dir_all(&parent).context(|| format!("creating {}", parent.display()))?;
    // Beside the toolchains folder, so that no search of it finds the
    // half-made toolchain and the rename stays on one volume. A process that
    // died while it made one left it here.
    let new = parent
        .parent()
        .unwrap_or(&parent)
        .join(format!(".{FOLDER}.new"));
    crate::owned_tree::remove(&new).context(|| format!("deleting {}", new.display()))?;
    build(&new, real, builds, &stamp)?;
    crate::owned_tree::remove(&made).context(|| format!("deleting {}", made.display()))?;
    std::fs::rename(&new, &made)
        .context(|| format!("moving {} to {}", new.display(), made.display()))?;
    Ok(made)
}

/// The file whose lock a process holds while it makes the toolchain
/// (`ensure`).
fn lock_path(places: &Places) -> PathBuf {
    places.root.join(".xcode-toolchain.lock")
}

/// Writes the toolchain into the folder <at>.
fn build(at: &Path, real: &Path, builds: &Path, stamp: &str) -> Result<()> {
    use std::os::unix::fs::symlink;
    let link = |from: &Path, to: &Path| {
        symlink(from, to).context(|| format!("linking {} to {}", to.display(), from.display()))
    };
    let bin = at.join("usr/bin");
    std::fs::create_dir_all(&bin).context(|| format!("creating {}", bin.display()))?;
    for entry in read_dir(&real.join("usr"))? {
        if entry.file_name() != "bin" {
            link(&entry.path(), &at.join("usr").join(entry.file_name()))?;
        }
    }
    for entry in read_dir(&real.join("usr/bin"))? {
        let name = entry.file_name();
        if !WRAPPED.iter().any(|tool| name == *tool) {
            link(&entry.path(), &bin.join(&name))?;
        }
    }
    for tool in WRAPPED {
        crate::whole_file::write_executable(&bin.join(tool), wrapper(real, builds, tool))?;
    }
    let developer = real.join("Developer");
    if developer.exists() {
        link(&developer, &at.join("Developer"))?;
    }
    crate::whole_file::write(
        &at.join("ToolchainInfo.plist"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\"><dict><key>Identifier</key><string>{IDENTIFIER}</string></dict></plist>\n"
        ),
    )?;
    // Last, so that a toolchain with a stamp is whole.
    crate::whole_file::write(&at.join(STAMP), stamp)
}

fn read_dir(dir: &Path) -> Result<Vec<std::fs::DirEntry>> {
    std::fs::read_dir(dir)
        .and_then(|entries| entries.collect())
        .context(|| format!("reading {}", dir.display()))
}

#[cfg(test)]
#[path = "xcode_toolchain_tests.rs"]
mod tests;
