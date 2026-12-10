//! The units of a profile folder, in either of cargo's layouts, and the
//! paths each one's files are at.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::{
    OUTPUT_DIRS, has_shared_folders, hashed_file, names_if_present, names_in, unit_dir,
    unit_folders,
};
use crate::fail::Result;
use crate::whole_file::lstat;

/// One build copy: a crate target for one profile, target and feature set.
pub struct Unit {
    pub fingerprint: Option<PathBuf>,
    place: Place,
}

/// Where a unit's files are, besides its fingerprint folder.
enum Place {
    /// Shared folders: its output files in deps/ and examples/, and
    /// build/<package>-<hash>/ for a build script's build or run.
    Shared {
        outputs: Vec<PathBuf>,
        build: Option<PathBuf>,
    },
    /// Unit folders: its own folder, build/<package>/<hash>/, with every
    /// entry in it but the fingerprint folder.
    Own { folder: PathBuf },
}

impl Unit {
    fn new() -> Unit {
        Unit {
            fingerprint: None,
            place: Place::Shared {
                outputs: Vec::new(),
                build: None,
            },
        }
    }

    /// Every path the unit's files are at: its fingerprint folder, and its
    /// outputs and build folder, or its own folder.
    pub fn paths(&self) -> Vec<PathBuf> {
        match &self.place {
            Place::Shared { outputs, build } => self
                .fingerprint
                .iter()
                .chain(outputs)
                .chain(build)
                .cloned()
                .collect(),
            Place::Own { folder } => vec![folder.clone()],
        }
    }

    /// When a build last used the unit, in seconds since 1970: the newest
    /// modification time of its fingerprint folder and the files in it
    /// (units/mod.rs), or of its paths for a unit with no fingerprint
    /// folder; None when none of them is there.
    pub fn last_use(&self) -> Result<Option<i64>> {
        use std::os::unix::fs::MetadataExt;
        let paths = match &self.fingerprint {
            Some(fingerprint) => std::iter::once(fingerprint.clone())
                .chain(
                    names_if_present(fingerprint)?
                        .into_iter()
                        .map(|name| fingerprint.join(name)),
                )
                .collect(),
            None => self.paths(),
        };
        let mut newest = None;
        for path in paths {
            if let Some(meta) = lstat(&path)? {
                newest = newest.max(Some(meta.mtime()));
            }
        }
        Ok(newest)
    }

    /// When each kind of run last used the unit, by the kind's key, from the
    /// files those runs left in its fingerprint folder (`record::MARKER`);
    /// none for a unit that no kind's run has used since builds began leaving
    /// them.
    pub fn kind_uses(&self) -> Result<Vec<(String, i64)>> {
        use std::os::unix::fs::MetadataExt;
        let Some(fingerprint) = &self.fingerprint else {
            return Ok(Vec::new());
        };
        let mut uses = Vec::new();
        for name in names_if_present(fingerprint)? {
            if let Some(kind) = name.strip_prefix(super::record::MARKER)
                && let Some(meta) = lstat(&fingerprint.join(&name))?
            {
                uses.push((kind.to_string(), meta.mtime()));
            }
        }
        Ok(uses)
    }

    /// The file a build script's run wrote its `cargo:` lines to, in either
    /// layout; None for a unit that is no run.
    pub fn printed(&self) -> Option<PathBuf> {
        match &self.place {
            Place::Shared { build, .. } => build.as_ref().map(|build| build.join("output")),
            Place::Own { folder } => Some(folder.join("run/stdout")),
        }
    }

    /// The file a build script's run wrote its OUT_DIR to, beside its
    /// `cargo:` lines; None for a unit that is no run. Cargo reads it when
    /// it reads the lines again, and replaces that OUT_DIR in them with
    /// the run's OUT_DIR where the folder now is, so a moved or cloned
    /// folder's run names its own new folder.
    pub fn root_output(&self) -> Option<PathBuf> {
        self.printed()
            .map(|printed| printed.with_file_name("root-output"))
    }
}

/// The units of one profile folder, in the order they were found.
#[derive(Default)]
pub struct Units {
    pub list: Vec<Unit>,
    index: HashMap<String, usize>,
}

impl Units {
    fn unit(&mut self, hash: &str) -> &mut Unit {
        let at = match self.index.get(hash) {
            Some(at) => *at,
            None => {
                self.list.push(Unit::new());
                self.index.insert(hash.to_string(), self.list.len() - 1);
                self.list.len() - 1
            }
        };
        &mut self.list[at]
    }
}

/// Every unit in <profile>, in either layout.
pub fn units_in(profile: &Path) -> Result<Units> {
    let mut units = Units::default();
    if has_shared_folders(profile)? {
        for name in names_in(&profile.join(".fingerprint"))? {
            if let Some((_, hash)) = unit_dir(&name) {
                let found = units.unit(hash);
                found.fingerprint = Some(profile.join(".fingerprint").join(&name));
            }
        }
        for dir in OUTPUT_DIRS {
            let dir = profile.join(dir);
            for name in names_if_present(&dir)? {
                if let Some((_, hash)) = hashed_file(&name)
                    && let Place::Shared { outputs, .. } = &mut units.unit(hash).place
                {
                    outputs.push(dir.join(&name));
                }
            }
        }
    }
    let build = profile.join("build");
    for name in names_if_present(&build)? {
        let path = build.join(&name);
        let folders = unit_folders(&path)?;
        if folders.is_empty() {
            if let Some((_, hash)) = unit_dir(&name)
                && let Place::Shared { build, .. } = &mut units.unit(hash).place
            {
                *build = Some(path.clone());
            }
            continue;
        }
        for (hash, folder) in folders {
            let found = units.unit(&hash);
            found.fingerprint = names_in(&folder)?
                .iter()
                .any(|entry| entry == "fingerprint")
                .then(|| folder.join("fingerprint"));
            found.place = Place::Own { folder };
        }
    }
    Ok(units)
}

/// How many of <profile>'s units, as `units_in` lists them, have a
/// fingerprint folder: the units cargo built there.
pub fn built_count(profile: &Path) -> Result<usize> {
    Ok(units_in(profile)?
        .list
        .iter()
        .filter(|unit| unit.fingerprint.is_some())
        .count())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A profile folder that holds both layouts lists each unit with its
    /// fingerprint folder.
    #[test]
    fn a_profile_folder_lists_its_units_in_either_layout() {
        let scratch = crate::testing::Scratch::new("units-layouts");
        let profile = scratch.dir.join("debug");
        let file = |path: &str| crate::testing::fill(&profile.join(path), 1);
        file(".fingerprint/dep-aaaaaaaaaaaaaaaa/lib-dep");
        file("deps/libdep-aaaaaaaaaaaaaaaa.rlib");
        file(".fingerprint/dep-bbbbbbbbbbbbbbbb/run-build-script-build-script-build");
        file("build/dep-bbbbbbbbbbbbbbbb/out/gen.rs");
        file("build/app/cccccccccccccccc/fingerprint/lib-app");
        file("build/app/cccccccccccccccc/out/libapp-cccccccccccccccc.rlib");
        file("build/app/dddddddddddddddd/fingerprint/run-build-script-build-script-build");
        file("build/app/dddddddddddddddd/out/gen.rs");
        file("build/app/dddddddddddddddd/run/stdout");
        let units = units_in(&profile).unwrap();
        let unit = |hash: &str| {
            units
                .list
                .iter()
                .find(|unit| {
                    unit.fingerprint
                        .as_ref()
                        .is_some_and(|f| f.to_string_lossy().contains(&hash.repeat(16)))
                })
                .unwrap_or_else(|| panic!("no unit {hash}"))
        };
        assert_eq!(units.list.len(), 4);
        assert_eq!(
            unit("c").fingerprint,
            Some(profile.join("build/app/cccccccccccccccc/fingerprint"))
        );
        assert_eq!(
            unit("a").fingerprint,
            Some(profile.join(".fingerprint/dep-aaaaaaaaaaaaaaaa"))
        );
    }
}
