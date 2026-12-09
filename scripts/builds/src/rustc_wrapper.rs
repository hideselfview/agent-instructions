//! `builds-rustc`: the compiler wrapper `builds cargo` gives cargo
//! (`cargo_env`). builds-rustc runs sccache with rustc's arguments, adding
//! `--remap-path-prefix=<folder>=.` for the folder cargo runs rustc in, and
//! for a crate whose build script wrote files into its OUT_DIR
//! `--remap-path-prefix=<OUT_DIR>=/OUT_DIR` after it. It sets
//! `SCCACHE_BASEDIRS` to that folder for the compile.
//!
//! cargo runs rustc for a workspace crate in the checkout's top folder, so
//! the paths rustc records in what it writes (debug information's source
//! paths and compile folder, `file!()`) name the checkout. With the remap the
//! same crate built in two checkouts writes the same bytes, which lets a file
//! system share their blocks and lets the bytes of every crate above it match
//! too. A build script's OUT_DIR is inside the checkout's target, and a crate
//! that includes a file its build script wrote there, as serde and thiserror
//! include `private.rs`, records that path; the later OUT_DIR remap wins over
//! the folder's for those paths, so they read `/OUT_DIR/...` wherever they
//! were built.
//!
//! The added arguments and rustc's own (`--out-dir`, the source path, `-L`)
//! name the checkout, and sccache hashes its arguments. `SCCACHE_BASEDIRS`
//! has sccache strip the folder from the arguments, the working folder and
//! the `CARGO_*` and `env!` variables before it hashes them, so a crate built
//! in one checkout hits the cache in every other. The remap cannot rewrite a
//! path a crate compiles in as text, such as `env!("CARGO_MANIFEST_DIR")`,
//! so `SCCACHE_BASEDIRS_VERBATIM_ENV_DEPS` has sccache hash those two
//! variables with the folder left in: a crate that reads them gets only its
//! own checkout's compile.
//!
//! `~/.local/bin/builds-rustc` is a symlink to builds (`builds install`,
//! `builds host setup`), and builds runs as the wrapper when started by that
//! name.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crate::fail;
use crate::fail::{Context, Result};

/// The name builds runs as the compiler wrapper under.
pub const NAME: &str = "builds-rustc";

/// The compiler cache the wrapper runs, found on PATH.
const SCCACHE: &str = "sccache";

/// The path an OUT_DIR becomes in what rustc writes.
const REMAPPED: &str = "/OUT_DIR";

/// The `RUSTC_WRAPPER` that `builds cargo` gives cargo when the caller's,
/// <caller>, is unset or sccache itself: this wrapper. None leaves the
/// caller's own wrapper in place, such as bae's clippy wrapper, which runs
/// this wrapper itself where it would run sccache. cargo reads the variable
/// before its config files, so the wrapper also replaces a repo's
/// `build.rustc-wrapper = "sccache"`.
pub fn cargo_env(caller: Option<&OsStr>, home: &Path) -> Option<PathBuf> {
    match caller {
        None => Some(crate::links::path(home, NAME)),
        Some(caller) if caller == OsStr::new(SCCACHE) => Some(crate::links::path(home, NAME)),
        Some(_) => None,
    }
}

/// The argument to add to rustc's for a crate whose OUT_DIR is <out_dir>
/// (None when it has no build script): the remap of that folder, when the
/// build script wrote anything there.
pub fn added_arg(out_dir: Option<&Path>) -> Result<Option<OsString>> {
    let Some(out_dir) = out_dir else {
        return Ok(None);
    };
    let mut entries =
        std::fs::read_dir(out_dir).context(|| format!("reading {}", out_dir.display()))?;
    if entries.next().is_none() {
        return Ok(None);
    }
    let mut remap = OsString::from("--remap-path-prefix=");
    remap.push(out_dir);
    remap.push("=");
    remap.push(REMAPPED);
    Ok(Some(remap))
}

/// The argument that has rustc write the folder <folder>, where cargo runs
/// it, as `.`.
pub fn folder_arg(folder: &Path) -> OsString {
    let mut remap = OsString::from("--remap-path-prefix=");
    remap.push(folder);
    remap.push("=.");
    remap
}

/// The variable that tells sccache which folder to strip before it hashes a
/// compile.
const BASEDIRS: &str = "SCCACHE_BASEDIRS";

/// The variable that names the variables sccache hashes with the folder
/// left in: a crate that compiles in `env!("CARGO_MANIFEST_DIR")` holds its
/// checkout's path, so it must not come from another checkout's compile.
const VERBATIM: &str = "SCCACHE_BASEDIRS_VERBATIM_ENV_DEPS";

/// Runs sccache with <args> (the compiler, then its arguments), the remap of
/// the current folder and what `added_arg` adds for the OUT_DIR in this
/// process's environment, in this process, with the current folder as
/// sccache's base folder. `run` returns only when it cannot start sccache.
pub fn run(args: &[OsString]) -> Result<std::convert::Infallible> {
    use std::os::unix::process::CommandExt;
    let folder = std::env::current_dir().context(|| "reading the current folder".to_string())?;
    let out_dir = std::env::var_os("OUT_DIR").map(PathBuf::from);
    let added = added_arg(out_dir.as_deref())?;
    crate::output::finish();
    let error = std::process::Command::new(SCCACHE)
        .args(args)
        .arg(folder_arg(&folder))
        .args(added)
        .env(BASEDIRS, &folder)
        .env(VERBATIM, "CARGO_MANIFEST_DIR,CARGO_MANIFEST_PATH")
        .exec();
    fail!("running {SCCACHE}: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Scratch;

    #[test]
    fn only_an_out_dir_with_files_gets_the_remap() {
        let scratch = Scratch::new("rustc-wrapper-remap");
        let out = scratch.dir.join("target/debug/build/serde/0d7b/out");
        std::fs::create_dir_all(&out).unwrap();
        assert_eq!(added_arg(None).unwrap(), None);
        assert_eq!(added_arg(Some(&out)).unwrap(), None, "an empty OUT_DIR");
        std::fs::write(out.join("private.rs"), "").unwrap();
        assert_eq!(
            added_arg(Some(&out)).unwrap(),
            Some(OsString::from(format!(
                "--remap-path-prefix={}=/OUT_DIR",
                out.display()
            )))
        );
        assert!(added_arg(Some(&scratch.dir.join("gone"))).is_err());
    }

    #[test]
    fn the_folder_cargo_runs_rustc_in_becomes_dot() {
        assert_eq!(
            folder_arg(Path::new("/Users/someone/dev/bae-worktrees/side-3")),
            OsString::from("--remap-path-prefix=/Users/someone/dev/bae-worktrees/side-3=.")
        );
    }

    #[test]
    fn the_wrapper_replaces_only_an_unset_wrapper_or_sccache() {
        let home = Path::new("/Users/someone");
        let wrapper = PathBuf::from("/Users/someone/.local/bin/builds-rustc");
        assert_eq!(cargo_env(None, home), Some(wrapper.clone()));
        assert_eq!(cargo_env(Some(OsStr::new("sccache")), home), Some(wrapper));
        assert_eq!(
            cargo_env(
                Some(OsStr::new("/d/bae/scripts/clippy-rustc-wrapper.sh")),
                home
            ),
            None
        );
        assert_eq!(cargo_env(Some(OsStr::new("")), home), None);
    }
}
