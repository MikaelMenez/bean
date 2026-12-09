use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::BeanError;
use crate::fs_util::format_sha256_hex;

static STATE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Extensões de código-fonte JVM monitoradas para compilação incremental.
const SOURCE_EXTENSIONS: &[&str] = &["java", "kt", "scala", "groovy", "clj", "cljc"];

/// Metadados de fingerprint de um arquivo individual.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileStamp {
    pub mtime_secs: u64,
    pub sha256: String,
}

/// Estado persistido em `target/.bean-build-state.json` para builds incrementais.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct BuildState {
    pub manifest_hash: String,
    pub lockfile_hash: String,
    pub jdk_id: String,
    #[serde(default)]
    pub compiler_args: Vec<String>,
    #[serde(default)]
    pub files: BTreeMap<String, FileStamp>,
}

/// Entrada coletada de arquivo-fonte ou recurso no projeto.
#[derive(Debug, Clone)]
pub struct TrackedResource {
    pub abs_path: PathBuf,
    pub rel_inside_root: PathBuf,
    pub key: String,
    pub stamp: FileStamp,
}

#[derive(Debug, Clone)]
pub struct TrackedSource {
    pub abs_path: PathBuf,
    pub rel_inside_root: PathBuf,
    pub key: String,
    pub stamp: FileStamp,
}

/// Decisão de build incremental produzida ao comparar o estado atual com o disco.
#[derive(Debug)]
pub enum BuildDecision {
    Cached,
    Incremental {
        changed_sources: Vec<TrackedSource>,
        changed_resources: Vec<TrackedResource>,
    },
    Full,
}

/// Conjunto completo de arquivos rastreados no build atual e plano incremental calculado.
#[derive(Debug)]
pub struct BuildPlan {
    pub decision: BuildDecision,
    pub all_sources: Vec<TrackedSource>,
    pub all_resources: Vec<TrackedResource>,
    pub next_state: BuildState,
}

impl BuildState {
    pub fn load(path: &Path) -> Option<Self> {
        let raw = fs::read_to_string(path).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), BeanError> {
        let json = serde_json::to_string_pretty(self).map_err(|source| BeanError::Json {
            context: "serializando estado incremental de build".to_string(),
            source,
        })?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(BeanError::Io)?;

        let seq = STATE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(
            ".bean-build-state.tmp.{}.{seq}",
            std::process::id()
        ));
        fs::write(&tmp_path, json.as_bytes()).map_err(BeanError::Io)?;
        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(BeanError::Io(err));
        }
        Ok(())
    }
}

/// Calcula o plano de build incremental (`Cached`, `Incremental` ou `Full`).
#[allow(clippy::too_many_arguments)]
pub fn plan_build(
    project_root: &Path,
    output_dir: &Path,
    state_path: &Path,
    source_dirs: &[PathBuf],
    resource_dirs: &[PathBuf],
    jdk_id: &str,
    compiler_args: &[String],
    no_incremental: bool,
) -> Result<BuildPlan, BeanError> {
    let manifest_hash = hash_optional_file(&project_root.join("Bean.toml"))?;
    let lockfile_hash = hash_optional_file(&project_root.join("Bean.lock"))?;

    let all_sources = collect_sources(project_root, source_dirs)?;
    let all_resources = collect_resources(project_root, resource_dirs)?;

    let mut next_files = BTreeMap::new();
    for s in &all_sources {
        next_files.insert(s.key.clone(), s.stamp.clone());
    }
    for r in &all_resources {
        next_files.insert(r.key.clone(), r.stamp.clone());
    }

    let next_state = BuildState {
        manifest_hash: manifest_hash.clone(),
        lockfile_hash: lockfile_hash.clone(),
        jdk_id: jdk_id.to_string(),
        compiler_args: compiler_args.to_vec(),
        files: next_files,
    };

    if no_incremental || !output_dir.is_dir() {
        return Ok(BuildPlan {
            decision: BuildDecision::Full,
            all_sources,
            all_resources,
            next_state,
        });
    }

    let Some(prev) = BuildState::load(state_path) else {
        return Ok(BuildPlan {
            decision: BuildDecision::Full,
            all_sources,
            all_resources,
            next_state,
        });
    };

    if prev.manifest_hash != manifest_hash
        || prev.lockfile_hash != lockfile_hash
        || prev.jdk_id != jdk_id
        || prev.compiler_args != compiler_args
    {
        return Ok(BuildPlan {
            decision: BuildDecision::Full,
            all_sources,
            all_resources,
            next_state,
        });
    }

    // Qualquer arquivo removido força full rebuild para limpar `.class` ou recursos obsoletos.
    let any_removed = prev
        .files
        .keys()
        .any(|k| !next_state.files.contains_key(k));
    if any_removed {
        return Ok(BuildPlan {
            decision: BuildDecision::Full,
            all_sources,
            all_resources,
            next_state,
        });
    }

    let changed_sources: Vec<TrackedSource> = all_sources
        .iter()
        .filter(|s| prev.files.get(&s.key) != Some(&s.stamp))
        .cloned()
        .collect();
    let changed_resources: Vec<TrackedResource> = all_resources
        .iter()
        .filter(|r| prev.files.get(&r.key) != Some(&r.stamp))
        .cloned()
        .collect();

    let decision = if changed_sources.is_empty() && changed_resources.is_empty() {
        BuildDecision::Cached
    } else {
        BuildDecision::Incremental {
            changed_sources,
            changed_resources,
        }
    };

    Ok(BuildPlan {
        decision,
        all_sources,
        all_resources,
        next_state,
    })
}

fn collect_sources(
    project_root: &Path,
    source_dirs: &[PathBuf],
) -> Result<Vec<TrackedSource>, BeanError> {
    let mut out = Vec::new();
    for dir in source_dirs {
        let abs_dir = if dir.is_absolute() {
            dir.clone()
        } else {
            project_root.join(dir)
        };
        if !abs_dir.is_dir() {
            continue;
        }
        walk_files(&abs_dir, &abs_dir, &mut |abs_path, rel_inside| {
            let is_source = abs_path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| {
                    SOURCE_EXTENSIONS
                        .iter()
                        .any(|s| s.eq_ignore_ascii_case(ext))
                });
            if !is_source {
                return Ok(());
            }
            let key = format!("src:{}", normalized_rel_key(project_root, abs_path));
            let stamp = compute_file_stamp(abs_path)?;
            out.push(TrackedSource {
                abs_path: abs_path.to_path_buf(),
                rel_inside_root: rel_inside.to_path_buf(),
                key,
                stamp,
            });
            Ok(())
        })?;
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(out)
}

fn collect_resources(
    project_root: &Path,
    resource_dirs: &[PathBuf],
) -> Result<Vec<TrackedResource>, BeanError> {
    let mut out = Vec::new();
    for dir in resource_dirs {
        let abs_dir = if dir.is_absolute() {
            dir.clone()
        } else {
            project_root.join(dir)
        };
        if !abs_dir.is_dir() {
            continue;
        }
        walk_files(&abs_dir, &abs_dir, &mut |abs_path, rel_inside| {
            if abs_path.file_name().and_then(|n| n.to_str()) == Some(".gitkeep") {
                return Ok(());
            }
            let key = format!("res:{}", normalized_rel_key(project_root, abs_path));
            let stamp = compute_file_stamp(abs_path)?;
            out.push(TrackedResource {
                abs_path: abs_path.to_path_buf(),
                rel_inside_root: rel_inside.to_path_buf(),
                key,
                stamp,
            });
            Ok(())
        })?;
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(out)
}

fn walk_files<F>(root: &Path, current: &Path, visitor: &mut F) -> Result<(), BeanError>
where
    F: FnMut(&Path, &Path) -> Result<(), BeanError>,
{
    let mut entries: Vec<PathBuf> = fs::read_dir(current)
        .map_err(BeanError::Io)?
        .filter_map(|e| e.ok().map(|de| de.path()))
        .collect();
    entries.sort();

    for path in entries {
        if path.is_dir() {
            walk_files(root, &path, visitor)?;
        } else if path.is_file() {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            visitor(&path, rel)?;
        }
    }
    Ok(())
}

fn normalized_rel_key(project_root: &Path, abs_path: &Path) -> String {
    let rel = abs_path.strip_prefix(project_root).unwrap_or(abs_path);
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

pub fn hash_optional_file(path: &Path) -> Result<String, BeanError> {
    if !path.is_file() {
        return Ok(String::new());
    }
    Ok(compute_file_stamp(path)?.sha256)
}

pub fn compute_file_stamp(path: &Path) -> Result<FileStamp, BeanError> {
    let meta = fs::metadata(path).map_err(BeanError::Io)?;
    let mtime_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let mut file = File::open(path).map_err(BeanError::Io)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(BeanError::Io)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(FileStamp {
        mtime_secs,
        sha256: format_sha256_hex(&hasher.finalize()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn incremental_plan_detects_cached_modified_and_deleted_files() {
        let tmp = tempdir().unwrap();
        let proj = tmp.path();
        let src_dir = proj.join("src").join("main").join("java");
        let res_dir = proj.join("src").join("main").join("resources");
        let classes_dir = proj.join("target").join("classes");
        let state_path = proj.join("target").join(".bean-build-state.json");

        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&res_dir).unwrap();
        fs::create_dir_all(&classes_dir).unwrap();
        fs::write(proj.join("Bean.toml"), "[project]\nname=\"app\"\nversion=\"0.1.0\"\n").unwrap();
        let main_java = src_dir.join("Main.java");
        let helper_java = src_dir.join("Helper.java");
        fs::write(&main_java, "class Main {}").unwrap();
        fs::write(&helper_java, "class Helper {}").unwrap();
        fs::write(res_dir.join("app.properties"), "k=v").unwrap();

        let srcs = vec![PathBuf::from("src/main/java")];
        let ress = vec![PathBuf::from("src/main/resources")];

        let plan1 = plan_build(proj, &classes_dir, &state_path, &srcs, &ress, "temurin@21", &[], false).unwrap();
        assert!(matches!(plan1.decision, BuildDecision::Full));
        plan1.next_state.save_atomic(&state_path).unwrap();

        // Nenhuma alteração -> Fast-Path Cached.
        let plan2 = plan_build(proj, &classes_dir, &state_path, &srcs, &ress, "temurin@21", &[], false).unwrap();
        assert!(matches!(plan2.decision, BuildDecision::Cached));

        // Alteração em um único arquivo -> Incremental com apenas esse arquivo.
        fs::write(&main_java, "class Main { int x = 1; }").unwrap();
        let plan3 = plan_build(proj, &classes_dir, &state_path, &srcs, &ress, "temurin@21", &[], false).unwrap();
        match plan3.decision {
            BuildDecision::Incremental { changed_sources, changed_resources } => {
                assert_eq!(changed_sources.len(), 1);
                assert_eq!(changed_sources[0].abs_path, main_java);
                assert!(changed_resources.is_empty());
            }
            other => panic!("esperado BuildDecision::Incremental, obtido {other:?}"),
        }
        plan3.next_state.save_atomic(&state_path).unwrap();

        // Remoção de arquivo -> Full rebuild.
        fs::remove_file(&helper_java).unwrap();
        let plan4 = plan_build(proj, &classes_dir, &state_path, &srcs, &ress, "temurin@21", &[], false).unwrap();
        assert!(matches!(plan4.decision, BuildDecision::Full));
    }
}
