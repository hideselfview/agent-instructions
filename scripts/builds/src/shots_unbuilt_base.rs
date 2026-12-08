//! The run that a shots run of a branch compares with when the branch's merge
//! base with origin/main did not build in the lane, as when the branch fixes a
//! main that does not build.
//!
//! A merge base that does not build renders none of the scenes it declares, so
//! its run of a prefix would have checked no scene and listed each scene under
//! the prefix among those its capture wrote no usable shot of. builds writes
//! that run's findings.json (the shots checker's findings_file.rs), with the
//! failed step as each scene's reason, and the branch's run compares with it as
//! with any run of the merge base (`builds shots run --before`): each of its
//! pairs is one the base never rendered, whose findings it lists and which fail
//! nothing (before.rs in the shots checker). The run counts those pairs on the
//! line that `builds land` prints (app_landing.rs).
//!
//! builds caches no such run, since it holds no picture: the folder of the
//! files goes when the build's shots runs end, and the next build of a branch
//! with the same merge base builds the merge base again.

use std::path::PathBuf;

use boards::app_build::Platform;
use serde_json::{Value, json};

use crate::fail::{Context, Result};
use crate::output::note;
use crate::places::Places;
use crate::shots_program::Versions;

/// The word the shots checker's findings.json gives the platform of a scene it
/// failed to capture (`FailedScene::platform`, the file word of the platform's
/// backend), which a reader of the file parses back.
fn file_word(platform: Platform) -> &'static str {
    match platform {
        Platform::Mac => "macos",
        Platform::Ios => "ios",
        Platform::Android => "android",
        Platform::Web => "web",
    }
}

/// The findings.json of a run of <commit> by the checker of <versions> that
/// checked no scene, since <commit> did not build: each of <scenes>, scenes of
/// <platform>, is one its capture wrote no usable shot of, for the reason
/// <why>.
pub fn text(
    versions: &Versions,
    commit: &str,
    platform: Platform,
    scenes: &[String],
    why: &str,
) -> String {
    let failed: Vec<Value> = scenes
        .iter()
        .map(|scene| json!({"scene": scene, "platform": file_word(platform), "error": why}))
        .collect();
    json!({
        "version": versions.comparison,
        "capture_version": versions.capture,
        "commit": commit,
        "scenes": [],
        "boards": {},
        "seen": {},
        "failed": failed,
        "problems": 0,
        "failing": scenes,
        "sizes": {},
        "components": [],
        "findings": [],
    })
    .to_string()
}

/// A folder of the runs of one merge base that did not build, one report
/// folder for each prefix, which goes when this drops.
pub struct UnbuiltRuns {
    folder: PathBuf,
}

impl UnbuiltRuns {
    /// A new, empty folder for such runs in builds' scratch folder on the
    /// volume of <places>.
    pub fn new(places: &Places) -> Result<UnbuiltRuns> {
        let scratch = places.root.join(".lists");
        std::fs::create_dir_all(&scratch).context(|| format!("creating {}", scratch.display()))?;
        let folder = crate::evict::make_temp_dir(&scratch, "unbuilt-base.")?;
        Ok(UnbuiltRuns { folder })
    }

    /// Writes the run of <prefix> (`text`) in a report folder of its own, and
    /// returns the path of its findings.json.
    pub fn write(
        &self,
        prefix: &str,
        versions: &Versions,
        commit: &str,
        platform: Platform,
        scenes: &[String],
        why: &str,
    ) -> Result<PathBuf> {
        let report = self.folder.join(prefix);
        std::fs::create_dir_all(&report).context(|| format!("creating {}", report.display()))?;
        let path = report.join(crate::shot_causes::FILE);
        std::fs::write(&path, text(versions, commit, platform, scenes, why))
            .context(|| format!("writing {}", path.display()))?;
        Ok(path)
    }
}

impl Drop for UnbuiltRuns {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.folder) {
            note(format!(
                "could not delete {}: {error}",
                self.folder.display()
            ));
        }
    }
}

#[cfg(test)]
#[path = "shots_unbuilt_base_tests.rs"]
mod tests;
