use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::BeanPaths;
use crate::error::BeanError;
use crate::fs_util::{create_dir_link, link_exists, remove_dir_link, unix_now_secs};
use crate::jdk::foojay::JdkPackage;
use crate::jdk::spec::{JdkSpec, compare_versions, version_matches};
use crate::platform::Platform;

/// Cache serializado em `~/.bean/cache/jdks-index.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedCatalog {
    pub fetched_at_unix: u64,
    pub platform: Platform,
    pub packages: Vec<JdkPackage>,
}

/// Representação de uma JDK instalada localmente em `~/.bean/jdks/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledJdk {
    pub dir_name: String,
    pub distribution: String,
    pub version: String,
    pub path: PathBuf,
    pub java_home: PathBuf,
}

impl InstalledJdk {
    pub fn spec_string(&self) -> String {
        format!("{}@{}", self.distribution, self.version)
    }
}

/// Carrega o índice de catálogo em cache se ainda estiver dentro do TTL e corresponder à plataforma atual.
pub fn load_cached_catalog(
    paths: &BeanPaths,
    platform: &Platform,
    ttl_hours: u64,
) -> Option<Vec<JdkPackage>> {
    let cache_path = paths.index_cache_path();
    let content = fs::read_to_string(&cache_path).ok()?;
    let cached: CachedCatalog = serde_json::from_str(&content).ok()?;

    if &cached.platform != platform {
        return None;
    }

    let now = unix_now_secs();
    let max_age = ttl_hours.saturating_mul(3600);
    if now.saturating_sub(cached.fetched_at_unix) >= max_age {
        return None;
    }

    Some(cached.packages)
}

/// Salva o catálogo de pacotes em `~/.bean/cache/jdks-index.json` de forma atômica.
pub fn save_cached_catalog(
    paths: &BeanPaths,
    platform: &Platform,
    packages: &[JdkPackage],
) -> Result<(), BeanError> {
    paths.ensure_layout()?;
    let payload = CachedCatalog {
        fetched_at_unix: unix_now_secs(),
        platform: platform.clone(),
        packages: packages.to_vec(),
    };

    let json = serde_json::to_string_pretty(&payload).map_err(|source| BeanError::Json {
        context: "serializando cache de catálogo".to_string(),
        source,
    })?;

    let target = paths.index_cache_path();
    let tmp = paths
        .cache_dir()
        .join(format!(".jdks-index.tmp.{}", std::process::id()));
    fs::write(&tmp, json).map_err(BeanError::Io)?;
    fs::rename(&tmp, &target).map_err(BeanError::Io)?;
    Ok(())
}

/// Lista todas as JDKs válidas instaladas em `~/.bean/jdks/`.
pub fn list_installed_jdks(paths: &BeanPaths) -> Result<Vec<InstalledJdk>, BeanError> {
    let jdks_dir = paths.jdks_dir();
    if !jdks_dir.exists() {
        return Ok(Vec::new());
    }

    let mut installed = Vec::new();
    for entry in fs::read_dir(&jdks_dir).map_err(BeanError::Io)? {
        let entry = entry.map_err(BeanError::Io)?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }

        let dir_name = entry.file_name().to_string_lossy().to_string();
        if dir_name.starts_with('.') {
            continue;
        }

        let Some((distribution, version)) = parse_install_dir_name(&dir_name) else {
            continue;
        };

        let Some(java_home) = detect_java_home(&path) else {
            continue;
        };

        installed.push(InstalledJdk {
            dir_name,
            distribution,
            version,
            path,
            java_home,
        });
    }

    installed.sort_by(|a, b| {
        a.distribution
            .cmp(&b.distribution)
            .then_with(|| compare_versions(&b.version, &a.version))
    });

    Ok(installed)
}

/// Resolve uma `<SPEC>` contra as JDKs instaladas localmente.
pub fn resolve_installed_jdk(
    installed: &[InstalledJdk],
    spec: &JdkSpec,
    default_distro: &str,
    prefer_default_distro: bool,
) -> Result<InstalledJdk, BeanError> {
    let mut matches: Vec<InstalledJdk> = match &spec.distribution {
        Some(distro) => installed
            .iter()
            .filter(|jdk| {
                jdk.distribution.eq_ignore_ascii_case(distro)
                    && version_matches(&spec.version, &jdk.version)
            })
            .cloned()
            .collect(),
        None => {
            let all_matches: Vec<InstalledJdk> = installed
                .iter()
                .filter(|jdk| version_matches(&spec.version, &jdk.version))
                .cloned()
                .collect();

            if prefer_default_distro {
                let default_matches: Vec<InstalledJdk> = all_matches
                    .iter()
                    .filter(|jdk| jdk.distribution.eq_ignore_ascii_case(default_distro))
                    .cloned()
                    .collect();
                if !default_matches.is_empty() {
                    default_matches
                } else {
                    all_matches
                }
            } else {
                all_matches
            }
        }
    };

    if matches.is_empty() {
        return Err(BeanError::JdkNotInstalled(spec.to_string()));
    }

    if matches.len() == 1 {
        return Ok(matches.remove(0));
    }

    let same_distro = matches
        .iter()
        .all(|m| m.distribution == matches[0].distribution);
    if prefer_default_distro && same_distro && spec.is_major_only() {
        matches.sort_by(|a, b| compare_versions(&b.version, &a.version));
        return Ok(matches.remove(0));
    }

    let candidates = matches
        .iter()
        .map(InstalledJdk::spec_string)
        .collect::<Vec<_>>()
        .join(", ");
    Err(BeanError::AmbiguousInstalledJdk {
        spec: spec.to_string(),
        candidates,
    })
}

/// Retorna a JDK atualmente apontada pelo link global `~/.bean/current`, se existir e for válida.
pub fn get_current_global_jdk(paths: &BeanPaths) -> Result<Option<InstalledJdk>, BeanError> {
    let link = paths.current_link();
    if !link_exists(&link) {
        return Ok(None);
    }

    let Ok(resolved) = fs::canonicalize(&link) else {
        return Ok(None);
    };
    let installed = list_installed_jdks(paths)?;
    for jdk in installed {
        if let Ok(canon_jdk) = fs::canonicalize(&jdk.path)
            && canon_jdk == resolved
        {
            return Ok(Some(jdk));
        }
    }

    Ok(None)
}

/// Atualiza `~/.bean/current` para apontar para `target_dir` via symlink (Unix) ou NTFS junction (Windows).
pub fn set_current_global_jdk(paths: &BeanPaths, target_dir: &Path) -> Result<(), BeanError> {
    paths.ensure_layout()?;
    create_dir_link(target_dir, &paths.current_link())
}

/// Remove o symlink/junction `~/.bean/current` se existir.
pub fn clear_current_global_jdk(paths: &BeanPaths) -> Result<(), BeanError> {
    remove_dir_link(&paths.current_link())
}

/// Determina o `JAVA_HOME` efetivo para uma instalação (tratando layout macOS `Contents/Home`).
pub fn detect_java_home(install_dir: &Path) -> Option<PathBuf> {
    let java_bin = if cfg!(windows) { "java.exe" } else { "java" };

    if install_dir.join("bin").join(java_bin).exists() {
        return Some(install_dir.to_path_buf());
    }

    let macos_home = install_dir.join("Contents").join("Home");
    if macos_home.join("bin").join(java_bin).exists() {
        return Some(macos_home);
    }

    None
}

/// Faz parsing do nome de pasta `<distro>-<version>` em `~/.bean/jdks/`.
pub fn parse_install_dir_name(dir_name: &str) -> Option<(String, String)> {
    let (distro, version) = dir_name.split_once('-')?;
    if distro.is_empty() || version.is_empty() {
        return None;
    }
    Some((distro.to_string(), version.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_util::extract_archive_atomically;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::fs::File;
    use std::io;
    use tar::Builder;
    use tempfile::tempdir;
    use zip::write::SimpleFileOptions;

    #[tokio::test]
    async fn extracts_tar_gz_stripping_top_level_dir_atomically() {
        let tmp = tempdir().unwrap();
        let paths = BeanPaths::from_root(tmp.path().join(".bean"));
        paths.ensure_layout().unwrap();

        let archive_path = paths.archives_dir().join("jdk-21.0.5.tar.gz");
        {
            let file = File::create(&archive_path).unwrap();
            let enc = GzEncoder::new(file, Compression::default());
            let mut tar = Builder::new(enc);

            let content = b"#!/bin/sh\necho 21.0.5\n";
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, "jdk-21.0.5+11/bin/java", &content[..])
                .unwrap();
            tar.finish().unwrap();
        }

        let final_dest = paths.jdks_dir().join("temurin-21.0.5");
        let dest = extract_archive_atomically(&archive_path, &paths.staging_dir(), &final_dest, false)
            .await
            .unwrap();
        assert_eq!(dest, final_dest);
        assert!(dest.join("bin").join("java").exists());

        let installed = list_installed_jdks(&paths).unwrap();
        assert_eq!(installed.len(), 1);
        assert_eq!(installed[0].distribution, "temurin");
        assert_eq!(installed[0].version, "21.0.5");
    }

    #[tokio::test]
    async fn extracts_zip_stripping_top_level_dir() {
        let tmp = tempdir().unwrap();
        let paths = BeanPaths::from_root(tmp.path().join(".bean"));
        paths.ensure_layout().unwrap();

        let archive_path = paths.archives_dir().join("zulu-17.0.13.zip");
        {
            let file = File::create(&archive_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = SimpleFileOptions::default().unix_permissions(0o755);
            let bin_rel = if cfg!(windows) {
                "zulu17/bin/java.exe"
            } else {
                "zulu17/bin/java"
            };
            zip.start_file(bin_rel, options).unwrap();
            io::Write::write_all(&mut zip, b"fake-java").unwrap();
            zip.finish().unwrap();
        }

        let final_dest = paths.jdks_dir().join("zulu-17.0.13");
        let dest = extract_archive_atomically(&archive_path, &paths.staging_dir(), &final_dest, false)
            .await
            .unwrap();
        let installed = list_installed_jdks(&paths).unwrap();
        assert_eq!(installed.len(), 1);
        assert_eq!(installed[0].path, dest);
    }

    #[tokio::test]
    async fn rejects_corrupted_tar_without_leaving_partial_dir_in_jdks() {
        let tmp = tempdir().unwrap();
        let paths = BeanPaths::from_root(tmp.path().join(".bean"));
        paths.ensure_layout().unwrap();

        let archive_path = paths.archives_dir().join("broken.tar.gz");
        fs::write(&archive_path, b"not-a-valid-gzip").unwrap();

        let final_dest = paths.jdks_dir().join("temurin-21.0.5");
        let res = extract_archive_atomically(&archive_path, &paths.staging_dir(), &final_dest, false)
            .await;
        assert!(res.is_err());
        assert!(!final_dest.exists());
    }

    #[test]
    fn manages_global_link_and_macos_java_home() {
        let tmp = tempdir().unwrap();
        let paths = BeanPaths::from_root(tmp.path().join(".bean"));
        paths.ensure_layout().unwrap();

        let jdk_dir = paths.jdks_dir().join("temurin-21.0.5");
        let java_bin_name = if cfg!(windows) { "java.exe" } else { "java" };
        let java_bin = jdk_dir.join("Contents").join("Home").join("bin").join(java_bin_name);
        fs::create_dir_all(java_bin.parent().unwrap()).unwrap();
        fs::write(&java_bin, b"").unwrap();

        set_current_global_jdk(&paths, &jdk_dir).unwrap();
        let cur = get_current_global_jdk(&paths).unwrap().unwrap();
        assert_eq!(cur.dir_name, "temurin-21.0.5");
        assert_eq!(cur.java_home, jdk_dir.join("Contents").join("Home"));

        clear_current_global_jdk(&paths).unwrap();
        assert!(get_current_global_jdk(&paths).unwrap().is_none());
    }
}
