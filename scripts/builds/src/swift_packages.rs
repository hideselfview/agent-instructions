//! The Mac's shared folder of Swift packages.
//!
//! An xcodebuild resolves a project's packages into the folder its
//! `-clonedSourcePackagesDirPath` names, and unpacks each package's binary
//! artifacts there: 2.9 GB of Sentry's frameworks for bae's apps. Every step
//! `builds programs hold` runs gets the folder `caches/swift-packages` of the
//! build volume in `ENV`, and a repo's scripts resolve each project into the
//! folder in it named for the project's lock file, so every checkout of the
//! Mac at the same lock file shares one copy.
//! The repo's scripts hold a lock of their own around each resolution, since
//! two into one empty folder at once fail. The folder is the shared cache
//! `swift-packages` (manifest.rs): when the volume is under the floor, the
//! floor deletes the lock files' folders, the least recently written first,
//! each only while it holds that folder's lock (cache_entries.rs).

use std::path::PathBuf;

use crate::places::Places;

/// The environment variable that names the folder.
pub const ENV: &str = "BUILDS_SWIFT_PACKAGES";

/// The shared cache's folder name in <root>/caches.
pub const NAME: &str = "swift-packages";

/// The folder.
pub fn dir(places: &Places) -> PathBuf {
    places.caches().join(NAME)
}
