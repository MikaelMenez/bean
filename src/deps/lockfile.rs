use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::deps::coord::{GroupArtifact, MavenCoord};
use crate::error::BeanError;
use crate::project::Manifest;

const LOCKFILE_HEADER: &str =
    "# Este arquivo é gerado automaticamente pelo bean. Não edite manualmente.\n";

pub const CURRENT_LOCKFILE_VERSION: u32 = 1;

/// Representação do arquivo `Bean.lock`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Lockfile {
    pub version: u32,
    #[serde(default)]
    pub package: Vec<LockedPackage>,
}

/// Pacote travado no `Bean.lock` com coordenadas portáveis, repositório de origem e hash SHA-256.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LockedPackage {
    pub group: String,
    pub artifact: String,
    pub version: String,
    pub scope: String,
    pub sha256: String,
    pub repository: String,
    #[serde(default)]
    pub dependencies: Vec<String>,
}

impl LockedPackage {
    pub fn coord(&self) -> MavenCoord {
        MavenCoord::new(&self.group, &self.artifact, &self.version)
    }

    pub fn group_artifact(&self) -> GroupArtifact {
        GroupArtifact {
            group: self.group.clone(),
            artifact: self.artifact.clone(),
        }
    }
}

impl Default for Lockfile {
    fn default() -> Self {
        Self {
            version: CURRENT_LOCKFILE_VERSION,
            package: Vec::new(),
        }
    }
}

static LOCK_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

impl Lockfile {
    pub fn from_file(path: &Path) -> Result<Self, BeanError> {
        let content = fs::read_to_string(path).map_err(BeanError::Io)?;
        let mut lock: Self = toml::from_str(&content).map_err(|source| BeanError::TomlRead {
            path: path.to_path_buf(),
            source,
        })?;
        lock.normalize();
        Ok(lock)
    }

    /// Grava `Bean.lock` atomicamente via arquivo temporário no mesmo diretório + `rename`.
    pub fn save_atomic(&self, path: &Path) -> Result<(), BeanError> {
        let mut normalized = self.clone();
        normalized.normalize();

        let body = toml::to_string_pretty(&normalized)?;
        let content = format!("{LOCKFILE_HEADER}{body}").replace("\r\n", "\n");

        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(BeanError::Io)?;

        let seq = LOCK_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(
            ".Bean.lock.tmp.{}.{}.{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            seq
        );
        let tmp_path = parent.join(tmp_name);
        fs::write(&tmp_path, content.as_bytes()).map_err(BeanError::Io)?;
        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(BeanError::Io(err));
        }
        Ok(())
    }

    pub fn normalize(&mut self) {
        for pkg in &mut self.package {
            pkg.dependencies.sort();
            pkg.dependencies.dedup();
        }
        self.package.sort_by(|a, b| {
            a.group
                .cmp(&b.group)
                .then_with(|| a.artifact.cmp(&b.artifact))
                .then_with(|| a.version.cmp(&b.version))
        });
    }

    /// Verifica sem acessar a rede se o `Bean.lock` está sincronizado com as dependências de `Bean.toml`.
    pub fn is_synced_with(&self, manifest: &Manifest) -> bool {
        if self.version != CURRENT_LOCKFILE_VERSION {
            return false;
        }

        let pkg_map: HashMap<GroupArtifact, &LockedPackage> = self
            .package
            .iter()
            .map(|p| (p.group_artifact(), p))
            .collect();

        if pkg_map.len() != self.package.len() {
            return false;
        }

        let mut reachable: HashSet<GroupArtifact> = HashSet::new();
        let mut queue: VecDeque<(GroupArtifact, HashSet<GroupArtifact>, bool)> = VecDeque::new();

        for (coord_str, spec) in &manifest.dependencies {
            let Ok(ga) = GroupArtifact::parse(coord_str) else {
                return false;
            };
            let Some(locked) = pkg_map.get(&ga) else {
                return false;
            };
            if locked.version != spec.version() || locked.scope != "compile" {
                return false;
            }

            let mut excludes = HashSet::new();
            if let crate::project::DependencySpec::Detailed(det) = spec {
                for ex in &det.excludes {
                    if let Ok(ex_ga) = GroupArtifact::parse(ex) {
                        excludes.insert(ex_ga);
                    }
                }
            }
            if reachable.insert(ga.clone()) {
                queue.push_back((ga, excludes, false));
            }
        }

        for (coord_str, spec) in &manifest.dev_dependencies {
            let Ok(ga) = GroupArtifact::parse(coord_str) else {
                return false;
            };
            let Some(locked) = pkg_map.get(&ga) else {
                return false;
            };
            if locked.version != spec.version() {
                return false;
            }

            let mut excludes = HashSet::new();
            if let crate::project::DependencySpec::Detailed(det) = spec {
                for ex in &det.excludes {
                    if let Ok(ex_ga) = GroupArtifact::parse(ex) {
                        excludes.insert(ex_ga);
                    }
                }
            }
            if reachable.insert(ga.clone()) {
                queue.push_back((ga, excludes, true));
            }
        }

        while let Some((ga, excludes, is_dev_branch)) = queue.pop_front() {
            let Some(locked) = pkg_map.get(&ga) else {
                return false;
            };
            for dep_coord in &locked.dependencies {
                let mut parts = dep_coord.split(':');
                let (Some(g), Some(a), Some(v), None) =
                    (parts.next(), parts.next(), parts.next(), parts.next())
                else {
                    return false;
                };
                let child_ga = GroupArtifact {
                    group: g.to_string(),
                    artifact: a.to_string(),
                };
                if excludes.contains(&child_ga) {
                    continue;
                }
                let Some(child_pkg) = pkg_map.get(&child_ga) else {
                    return false;
                };
                if child_pkg.version != v {
                    return false;
                }
                if !is_dev_branch && child_pkg.scope != "compile" {
                    return false;
                }
                if reachable.insert(child_ga.clone()) {
                    queue.push_back((child_ga, excludes.clone(), is_dev_branch));
                }
            }
        }

        // Qualquer pacote extra em Bean.lock que não seja alcançável indica lockfile desatualizado.
        reachable.len() == self.package.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{DependencySpec, DetailedDependency};
    use std::collections::BTreeMap;
    use tempfile::tempdir;

    #[test]
    fn saves_atomically_and_checks_sync_with_manifest() {
        let mut deps = BTreeMap::new();
        deps.insert(
            "com.fasterxml.jackson.core:jackson-databind".to_string(),
            DependencySpec::Detailed(DetailedDependency {
                version: "2.18.1".to_string(),
                excludes: vec!["com.fasterxml.jackson.core:jackson-annotations".to_string()],
                optional: false,
            }),
        );

        let manifest = Manifest {
            dependencies: deps,
            ..Default::default()
        };

        let lock = Lockfile {
            version: 1,
            package: vec![
                LockedPackage {
                    group: "com.fasterxml.jackson.core".to_string(),
                    artifact: "jackson-databind".to_string(),
                    version: "2.18.1".to_string(),
                    scope: "compile".to_string(),
                    sha256: "deadbeef".to_string(),
                    repository: "https://repo1.maven.org/maven2".to_string(),
                    dependencies: vec![
                        "com.fasterxml.jackson.core:jackson-core:2.18.1".to_string(),
                    ],
                },
                LockedPackage {
                    group: "com.fasterxml.jackson.core".to_string(),
                    artifact: "jackson-core".to_string(),
                    version: "2.18.1".to_string(),
                    scope: "compile".to_string(),
                    sha256: "cafebabe".to_string(),
                    repository: "https://repo1.maven.org/maven2".to_string(),
                    dependencies: vec![],
                },
            ],
        };

        assert!(lock.is_synced_with(&manifest));

        let tmp = tempdir().unwrap();
        let lock_path = tmp.path().join("Bean.lock");
        lock.save_atomic(&lock_path).unwrap();
        let text = fs::read_to_string(&lock_path).unwrap();
        assert!(text.starts_with(LOCKFILE_HEADER));

        let reloaded = Lockfile::from_file(&lock_path).unwrap();
        assert!(reloaded.is_synced_with(&manifest));

        // Alterar versão no manifesto invalida o lockfile.
        let mut modified = manifest.clone();
        modified.dependencies.insert(
            "com.fasterxml.jackson.core:jackson-databind".to_string(),
            DependencySpec::Simple("2.18.2".to_string()),
        );
        assert!(!reloaded.is_synced_with(&modified));
    }
}
