//! Generation-owned display data for registered source manifests. Never used
//! to admit a package, validate a receipt, grant permissions or launch a skill.
use crate::manifest::{
    BuildAdapter, BuildNetworkPolicy, InstallSpec, PackageManifest, PackageMetadata,
};
use crate::{metadata_file, SkillSdkResult};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub struct DisplayMetadata {
    pub package: PackageMetadata,
    pub install: InstallSpec,
    pub adapter: BuildAdapter,
    pub network: BuildNetworkPolicy,
    has_aipp: bool,
}

type Entry = ([u8; 32], Arc<DisplayMetadata>);

/// Paths come only from the captured registry. Each path has at most one
/// digest. Dropping the registry drops all associated display data.
#[derive(Default)]
pub struct SourceCatalog(Mutex<HashMap<PathBuf, Entry>>);

impl SourceCatalog {
    pub fn metadata(&self, path: &Path) -> SkillSdkResult<Arc<DisplayMetadata>> {
        self.read(path, false).map(|(entry, _)| entry)
    }

    /// Only skip parsing if the same validated bytes had no AiPP. An actual
    /// app always goes through fresh manifest and host checks.
    pub fn aipp_manifest(&self, path: &Path) -> SkillSdkResult<Option<PackageManifest>> {
        self.read(path, true).map(|(_, manifest)| manifest)
    }

    fn read(
        &self,
        path: &Path,
        need_app: bool,
    ) -> SkillSdkResult<(Arc<DisplayMetadata>, Option<PackageManifest>)> {
        let raw = metadata_file::manifest_text(path, metadata_file::LeafLinks::Follow)?;
        let digest: [u8; 32] = Sha256::digest(raw.as_bytes()).into();
        if let Ok(entries) = self.0.lock() {
            if let Some((previous, entry)) = entries.get(path) {
                if *previous == digest && !(need_app && entry.has_aipp) {
                    return Ok((entry.clone(), None));
                }
            }
        }
        // Never hold the lock during disk I/O, parsing or validation.
        let manifest = PackageManifest::from_toml_str(&raw)?;
        let entry = Arc::new(DisplayMetadata {
            package: manifest.package.clone(),
            install: manifest.install.clone(),
            adapter: manifest.build.adapter,
            network: manifest.build.network,
            has_aipp: manifest.aipp.is_some(),
        });
        if let Ok(mut entries) = self.0.lock() {
            entries.insert(path.to_owned(), (digest, entry.clone()));
        }
        let app = (need_app && entry.has_aipp).then_some(manifest);
        Ok((entry, app))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_catalog_tracks_replacement_invalid_data_and_app_transitions() {
        let dir = std::env::temp_dir().join(format!("source-catalog-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("skill.toml");
        let no_app = include_str!("../../../optional_skills/weather/skill.toml");
        let with_app = include_str!("../../skills/audio_transcribe/skill.toml");
        std::fs::write(&path, no_app).unwrap();
        let cache = SourceCatalog::default();
        let first = cache.metadata(&path).unwrap();
        assert!(Arc::ptr_eq(&first, &cache.metadata(&path).unwrap()));
        assert!(cache.aipp_manifest(&path).unwrap().is_none());
        let replacement = no_app.replacen(&first.package.version, "9.9.9", 1);
        assert_eq!(no_app.len(), replacement.len());
        std::fs::write(&path, replacement).unwrap();
        assert_eq!(cache.metadata(&path).unwrap().package.version, "9.9.9");
        std::fs::write(&path, with_app).unwrap();
        assert!(cache.aipp_manifest(&path).unwrap().is_some());
        assert!(cache.aipp_manifest(&path).unwrap().is_some());
        std::fs::write(&path, "[invalid").unwrap();
        assert!(cache.metadata(&path).is_err());
        assert!(cache.aipp_manifest(&path).is_err());
        std::fs::remove_file(&path).unwrap();
        assert!(cache.metadata(&path).is_err());
        std::fs::remove_dir(&dir).unwrap();
    }
}
