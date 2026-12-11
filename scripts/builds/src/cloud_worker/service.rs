//! What `builds install` puts on the server's Mac for the cloud boxes: the
//! AWS CLI, from AWS's package, and the launchd job that runs `builds
//! cloud-worker run`. On a Mac that does not run the server, it unloads and
//! removes the job.

use std::path::{Path, PathBuf};

use crate::fail;
use crate::fail::{Context, Result};
use crate::output::note;
use crate::places::Places;
use crate::service_manager::Manager;
use crate::system::{Program, System};

/// The AWS CLI release builds runs. To move the pin, change all three.
const AWS_VERSION: &str = "2.43.7";
const AWS_URL: &str = "https://awscli.amazonaws.com/AWSCLIV2-2.43.7.pkg";
const AWS_SHA256: &str = "1b127928d0ab5383fbeba6af3ce03adb67b43d8a8d068c4873efbe9c627a8958";

/// The names of the folders of the CLI's releases and of the job's program
/// (service_program.rs).
const AWS_SERVICE: &str = "aws-cli";
const SERVICE: &str = "cloud-worker";

/// The job's launchd label, and its manager.
const LABEL: &str = "local.builds-cloud-worker";
const MANAGER: Manager = Manager { label: LABEL };

/// The file the job's output goes to, relative to the home folder.
const LOG_FILE: &str = "Library/Logs/builds-cloud-worker.log";

/// The job's file, relative to the home folder.
fn job_file() -> String {
    format!("Library/LaunchAgents/{LABEL}.plist")
}

/// Where the installed AWS CLI's program is, in <home>.
pub fn aws_program(home: &Path) -> PathBuf {
    crate::service_program::folder(home, AWS_SERVICE, AWS_VERSION).join("aws-cli/aws")
}

/// Installs the job on the server's Mac, which <serves> says this one is, and
/// removes it from another.
pub fn install(places: &Places, system: &System, serves: bool) -> Result<()> {
    let home = places.home.as_path();
    let path = home.join(job_file());
    if !serves {
        if MANAGER.read_job(system, places.uid)?.is_some() {
            MANAGER.stop(system, places.uid)?;
            note(format!("unloaded {LABEL}"));
        }
        if crate::whole_file::remove_if_present(&path)? {
            note(format!("removed {}", path.display()));
        }
        return Ok(());
    }
    let releases = crate::service_program::hold(home, AWS_SERVICE)?;
    releases.put_folder(AWS_VERSION, |dir| fill_aws(system, dir))?;
    releases.remove_others(&[AWS_VERSION])?;
    let version = env!("BUILDS_SOURCE");
    let programs = crate::service_program::hold(home, SERVICE)?;
    let builds = programs.put(version, &crate::this_program()?, version)?;
    let log = home.join(LOG_FILE);
    for file in [&path, &log] {
        let folder = file.parent().expect("a file has a folder");
        std::fs::create_dir_all(folder).context(|| format!("creating {}", folder.display()))?;
    }
    let changed = crate::install::write_if_changed(&path, &plist(&builds, &log))?;
    let loaded = MANAGER.read_job(system, places.uid)?.is_some();
    if changed || !loaded {
        if loaded {
            MANAGER.stop(system, places.uid)?;
        }
        MANAGER.start(system, places.uid, &path)?;
        note(format!("loaded {LABEL}"));
    }
    programs.remove_others(&[version])
}

/// Fills <dir> with the AWS CLI: installs AWS's package there for the current
/// user, which needs no sudo.
fn fill_aws(system: &System, dir: &Path) -> Result<()> {
    note(format!("downloading the AWS CLI {AWS_VERSION}"));
    let package = dir.join("AWSCLIV2.pkg");
    crate::download::file(AWS_URL, &package, "the AWS CLI")?;
    crate::download::checked(&package, AWS_URL, AWS_SHA256)?;
    let choices = dir.join("choices.xml");
    crate::whole_file::write(&choices, choices_xml(dir))?;
    let output = system
        .command(Program::Installer)?
        .arg("-pkg")
        .arg(&package)
        .args(["-target", "CurrentUserHomeDirectory"])
        .arg("-applyChoiceChangesXML")
        .arg(&choices)
        .output()
        .context(|| "running installer".to_string())?;
    if !output.status.success() {
        fail!(
            "installer failed to install the AWS CLI ({}): {}",
            output.status,
            String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).trim()
        );
    }
    for file in [&package, &choices] {
        std::fs::remove_file(file).context(|| format!("removing {}", file.display()))?;
    }
    Ok(())
}

/// The choice that has the package install into <dir>.
fn choices_xml(dir: &Path) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<array>
  <dict>
    <key>choiceAttribute</key>
    <string>customLocation</string>
    <key>attributeSetting</key>
    <string>{}</string>
    <key>choiceIdentifier</key>
    <string>default</string>
  </dict>
</array>
</plist>
"#,
        dir.display()
    )
}

/// launchd's job: runs `<builds> cloud-worker run` and starts it again
/// whenever it exits.
fn plist(builds: &Path, log: &Path) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<!-- Written by builds install. -->
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{builds}</string>
    <string>cloud-worker</string>
    <string>run</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>10</integer>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#,
        builds = builds.display(),
        log = log.display()
    )
}
