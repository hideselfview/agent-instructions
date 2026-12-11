//! bazel-diff (<https://github.com/Tinder/bazel-diff>), which hashes each
//! target of a workspace's graph, its definition and its inputs, and lists the
//! targets whose hashes differ between two such files (affected.rs). builds
//! pins one release, downloads its macOS binary to the build volume on first
//! use, and gives it builds' bazelisk, so the queries it runs read the
//! workspace's .bazelversion. It runs only `bazel query` and other commands
//! that read the graph, so it executes no action.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::fail;
use crate::fail::{Context, Result};
use crate::places::Places;

/// The release that builds runs.
const VERSION: &str = "82.0.0";

/// Where the release's binary is, and its sha256.
const URL: &str =
    "https://github.com/Tinder/bazel-diff/releases/download/v82.0.0/bazel-diff-rust-macos-arm64";
const SHA256: &str = "1a6527065d3315abd3281ac1a39f0b530a0b760f45239d3c08e011efd8ce31a6";

/// The pinned bazel-diff and the bazelisk it runs.
pub struct BazelDiff {
    program: PathBuf,
    bazelisk: PathBuf,
    bazelisk_home: PathBuf,
}

/// The hashes of one workspace's graph: the file of each target's hash, and
/// the file of the dependencies between targets.
pub struct Hashes {
    hashes: PathBuf,
    edges: PathBuf,
}

impl BazelDiff {
    /// The release in <places>, downloaded first when it is not there.
    pub fn pinned(places: &Places) -> Result<BazelDiff> {
        let folder = places
            .root
            .join(crate::affected::FOLDER)
            .join(format!("bazel-diff-{VERSION}"));
        let program = folder.join("bazel-diff");
        if !program.is_file() {
            download(&folder, &program)?;
        }
        let (bazelisk, bazelisk_home) = crate::bazel::bazelisk(places);
        Ok(BazelDiff {
            program,
            bazelisk,
            bazelisk_home,
        })
    }

    /// Runs <args> of bazel-diff, which fails with what it printed.
    fn run(&self, args: &[&std::ffi::OsStr]) -> Result<()> {
        let mut command = Command::new(&self.program);
        command
            .args(args)
            // bazel-diff starts Bazel in the workspace too, so its server
            // gets the options of the others.
            .arg(format!(
                "--bazelStartupOptions={}",
                crate::bazel::STARTUP_OPTIONS.join(" ")
            ))
            .env("BAZELISK_HOME", &self.bazelisk_home)
            .stdin(Stdio::null());
        // A commit's hook has git's variables, which name its checkout.
        crate::checkout::without_git_variables(&mut command)?;
        let output = command
            .output()
            .context(|| format!("running {}", self.program.display()))?;
        if !output.status.success() {
            let words: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
            fail!(
                "bazel-diff {} failed ({}):\n{}",
                words.join(" "),
                output.status,
                String::from_utf8_lossy(&output.stderr).trim_end()
            );
        }
        Ok(())
    }

    /// The hashes of the workspace at <workspace>, written to files whose
    /// names start with <out>. With <keep_going>, a package that fails to load
    /// is left out instead of failing the run.
    pub fn hashes(&self, workspace: &Path, out: &Path, keep_going: bool) -> Result<Hashes> {
        let written = Hashes {
            hashes: out.with_extension("json"),
            edges: out.with_extension("edges.json"),
        };
        let mut args: Vec<&std::ffi::OsStr> = vec![
            "generate-hashes".as_ref(),
            "--workspacePath".as_ref(),
            workspace.as_os_str(),
            "--bazelPath".as_ref(),
            self.bazelisk.as_os_str(),
            "--depEdgesFile".as_ref(),
            written.edges.as_os_str(),
        ];
        if keep_going {
            args.push("--keep_going".as_ref());
        }
        args.push(written.hashes.as_os_str());
        self.run(&args)?;
        Ok(written)
    }

    /// The JSON list of the targets of <end> whose hashes differ from
    /// <start>'s, each with its distance from a target that changed itself.
    pub fn impacted(&self, workspace: &Path, start: &Hashes, end: &Hashes) -> Result<String> {
        let out = end.hashes.with_extension("impacted.json");
        self.run(&[
            "get-impacted-targets".as_ref(),
            "--startingHashes".as_ref(),
            start.hashes.as_os_str(),
            "--finalHashes".as_ref(),
            end.hashes.as_os_str(),
            "--depEdgesFile".as_ref(),
            end.edges.as_os_str(),
            "--workspacePath".as_ref(),
            workspace.as_os_str(),
            "--bazelPath".as_ref(),
            self.bazelisk.as_os_str(),
            "--output".as_ref(),
            out.as_os_str(),
        ])?;
        std::fs::read_to_string(&out).context(|| format!("reading {}", out.display()))
    }
}

/// Downloads the release into <folder> and moves it to <program> once its
/// sha256 is the pinned one.
fn download(folder: &Path, program: &Path) -> Result<()> {
    std::fs::create_dir_all(folder).context(|| format!("creating {}", folder.display()))?;
    crate::output::note(format!(
        "downloading bazel-diff {VERSION} into {}",
        folder.display()
    ));
    let staged = folder.join(format!(".bazel-diff.{}", crate::text::staged_suffix()));
    crate::download::file(URL, &staged, &format!("bazel-diff {VERSION}"))?;
    let bytes = crate::download::checked(&staged, URL, SHA256)?;
    crate::whole_file::write_executable(program, &bytes)?;
    std::fs::remove_file(&staged).context(|| format!("removing {}", staged.display()))
}
