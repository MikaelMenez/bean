use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use indicatif::ProgressBar;
use reqwest::Client;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncWriteExt, BufWriter};

use crate::config::BeanPaths;
use crate::deps::coord::{GroupArtifact, MavenCoord};
use crate::deps::pom::parse_maven_metadata;
use crate::error::BeanError;
use crate::fs_util::{ensure_http_success, format_sha256_hex};

pub const MAVEN_CENTRAL_URL: &str = "https://repo1.maven.org/maven2";
const DOWNLOAD_BUFFER_BYTES: usize = 128 * 1024;

/// Cliente Maven multi-repositório com cache global em `~/.bean/cache/`.
#[derive(Debug, Clone)]
pub struct MavenCacheClient {
    pub paths: BeanPaths,
    pub http: Client,
    pub repos: Vec<String>,
}

impl MavenCacheClient {
    pub fn new(paths: BeanPaths, extra_repos: &[String]) -> Result<Self, BeanError> {
        paths.ensure_layout()?;
        let http = Client::builder()
            .tcp_nodelay(true)
            .connect_timeout(Duration::from_secs(15))
            .user_agent(concat!("bean/", env!("CARGO_PKG_VERSION")))
            .build()?;

        let mut repos = Vec::new();
        repos.push(MAVEN_CENTRAL_URL.to_string());
        for r in extra_repos {
            let clean = r.trim().trim_end_matches('/').to_string();
            if !clean.is_empty() && !repos.contains(&clean) {
                repos.push(clean);
            }
        }

        Ok(Self { paths, http, repos })
    }

    /// Descobre a versão estável mais recente consultando `maven-metadata.xml`.
    pub async fn fetch_latest_version(&self, ga: &GroupArtifact) -> Result<String, BeanError> {
        for repo in &self.repos {
            let url = ga.metadata_url(repo);
            let resp = self.http.get(&url).send().await?;
            if resp.status() == reqwest::StatusCode::NOT_FOUND {
                continue;
            }
            let resp = ensure_http_success(resp, &url).await?;
            let xml = resp.text().await?;
            if let Some(ver) = parse_maven_metadata(&xml, &url)? {
                return Ok(ver);
            }
        }

        Err(BeanError::MavenArtifactNotFound { coord: ga.key() })
    }

    /// Obtém o `.pom` (do cache local em O(1) ou via rede) retornando `(xml, repo_url)`.
    pub async fn fetch_pom_xml(&self, coord: &MavenCoord) -> Result<(String, String), BeanError> {
        let poms_root = self.paths.cache_poms_dir();
        let pom_path = coord.safe_cache_pom_path(&poms_root)?;
        let repo_sidecar = pom_path.with_extension("pom.repo");

        if pom_path.is_file() {
            let xml = fs::read_to_string(&pom_path).map_err(BeanError::Io)?;
            let repo = fs::read_to_string(&repo_sidecar)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| self.repos[0].clone());
            return Ok((xml, repo));
        }

        for repo in &self.repos {
            let resolved_ver = self.resolve_snapshot_version(coord, repo).await;
            let url = coord.pom_url_with_version(repo, &resolved_ver);
            let resp = self.http.get(&url).send().await?;
            if resp.status() == reqwest::StatusCode::NOT_FOUND {
                continue;
            }
            let resp = ensure_http_success(resp, &url).await?;
            let xml = resp.text().await?;

            atomic_write_bytes(&pom_path, xml.as_bytes()).await?;
            let _ = atomic_write_bytes(&repo_sidecar, repo.as_bytes()).await;
            return Ok((xml, repo.clone()));
        }

        Err(BeanError::MavenArtifactNotFound {
            coord: coord.to_string(),
        })
    }

    /// Garante que o `.jar` esteja em `~/.bean/cache/jars/` e validado por SHA-256.
    pub async fn ensure_jar_cached(
        &self,
        coord: &MavenCoord,
        preferred_repo: Option<&str>,
        expected_sha256: Option<&str>,
        pb: Option<&ProgressBar>,
    ) -> Result<(PathBuf, String), BeanError> {
        let jars_root = self.paths.cache_jars_dir();
        let jar_path = coord.safe_cache_jar_path(&jars_root)?;
        let sha_path = coord.safe_cache_jar_sha256_path(&jars_root)?;

        if jar_path.is_file() {
            let actual_sha = compute_file_sha256_readonly(&jar_path)?;
            if let Some(exp) = expected_sha256.filter(|s| !s.is_empty()) {
                if actual_sha.eq_ignore_ascii_case(exp) {
                    if !sha_path.is_file() {
                        let _ = atomic_write_bytes(&sha_path, actual_sha.as_bytes()).await;
                    }
                    if let Some(bar) = pb {
                        bar.inc(1);
                    }
                    return Ok((jar_path, actual_sha));
                }
                // Cache divergente do hash esperado no lockfile -> rebaixa.
            } else if sha_path.is_file() {
                if let Ok(stored) = fs::read_to_string(&sha_path)
                    && stored.trim().eq_ignore_ascii_case(&actual_sha)
                {
                    if let Some(bar) = pb {
                        bar.inc(1);
                    }
                    return Ok((jar_path, actual_sha));
                }
                // Sidecar .sha256 divergente do arquivo em cache -> rebaixa para garantir integridade.
            } else {
                let _ = atomic_write_bytes(&sha_path, actual_sha.as_bytes()).await;
                if let Some(bar) = pb {
                    bar.inc(1);
                }
                return Ok((jar_path, actual_sha));
            }
        }

        let mut repo_order: Vec<String> = Vec::new();
        if let Some(pref) = preferred_repo {
            let clean = pref.trim().trim_end_matches('/').to_string();
            if !clean.is_empty() {
                repo_order.push(clean);
            }
        }
        for r in &self.repos {
            if !repo_order.contains(r) {
                repo_order.push(r.clone());
            }
        }

        for repo in &repo_order {
            let resolved_ver = self.resolve_snapshot_version(coord, repo).await;
            let jar_url = coord.jar_url_with_version(repo, &resolved_ver);
            let resp = self.http.get(&jar_url).send().await?;
            if resp.status() == reqwest::StatusCode::NOT_FOUND {
                continue;
            }
            let resp = ensure_http_success(resp, &jar_url).await?;

            let remote_checksum = self.fetch_remote_checksum(&jar_url).await?;
            let (tmp_jar_path, actual_sha256, actual_sha1) =
                stream_to_temp_and_hash(resp, &jar_path).await?;

            if let Some(exp_256) = expected_sha256.filter(|s| !s.is_empty())
                && !actual_sha256.eq_ignore_ascii_case(exp_256)
            {
                let _ = tokio::fs::remove_file(&tmp_jar_path).await;
                return Err(BeanError::ArtifactChecksumMismatch {
                    algo: "SHA-256".to_string(),
                    filename: coord.jar_filename(),
                    expected: exp_256.to_ascii_lowercase(),
                    actual: actual_sha256,
                });
            }

            if let Some(remote) = remote_checksum {
                match remote {
                    RemoteChecksum::Sha256(exp) if !actual_sha256.eq_ignore_ascii_case(&exp) => {
                        let _ = tokio::fs::remove_file(&tmp_jar_path).await;
                        return Err(BeanError::ArtifactChecksumMismatch {
                            algo: "SHA-256".to_string(),
                            filename: coord.jar_filename(),
                            expected: exp,
                            actual: actual_sha256,
                        });
                    }
                    RemoteChecksum::Sha1(exp) if !actual_sha1.eq_ignore_ascii_case(&exp) => {
                        let _ = tokio::fs::remove_file(&tmp_jar_path).await;
                        return Err(BeanError::ArtifactChecksumMismatch {
                            algo: "SHA-1".to_string(),
                            filename: coord.jar_filename(),
                            expected: exp,
                            actual: actual_sha1,
                        });
                    }
                    _ => {}
                }
            }

            if let Err(err) = tokio::fs::rename(&tmp_jar_path, &jar_path).await {
                let _ = tokio::fs::remove_file(&tmp_jar_path).await;
                return Err(BeanError::Io(err));
            }
            atomic_write_bytes(&sha_path, actual_sha256.as_bytes()).await?;
            if let Some(bar) = pb {
                bar.inc(1);
            }
            return Ok((jar_path, actual_sha256));
        }

        Err(BeanError::MavenArtifactNotFound {
            coord: coord.to_string(),
        })
    }

    async fn resolve_snapshot_version(&self, coord: &MavenCoord, repo: &str) -> String {
        if !coord.is_snapshot() {
            return coord.version.clone();
        }
        let meta_url = coord.snapshot_metadata_url(repo);
        if let Ok(resp) = self.http.get(&meta_url).send().await {
            if resp.status().is_success() {
                if let Ok(xml) = resp.text().await {
                    if let Some(ts_ver) =
                        crate::deps::pom::parse_snapshot_version(&xml, &coord.version)
                    {
                        return ts_ver;
                    }
                }
            }
        }
        coord.version.clone()
    }

    async fn fetch_remote_checksum(
        &self,
        artifact_url: &str,
    ) -> Result<Option<RemoteChecksum>, BeanError> {
        let sha256_url = format!("{artifact_url}.sha256");
        if let Ok(resp) = self.http.get(&sha256_url).send().await
            && resp.status().is_success()
            && let Ok(text) = resp.text().await
            && let Some(hex) = extract_hex_token(&text, 64)
        {
            return Ok(Some(RemoteChecksum::Sha256(hex)));
        }

        let sha1_url = format!("{artifact_url}.sha1");
        if let Ok(resp) = self.http.get(&sha1_url).send().await
            && resp.status().is_success()
            && let Ok(text) = resp.text().await
            && let Some(hex) = extract_hex_token(&text, 40)
        {
            return Ok(Some(RemoteChecksum::Sha1(hex)));
        }

        Ok(None)
    }
}

enum RemoteChecksum {
    Sha256(String),
    Sha1(String),
}

async fn stream_to_temp_and_hash(
    resp: reqwest::Response,
    final_path: &Path,
) -> Result<(PathBuf, String, String), BeanError> {
    let parent = final_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(BeanError::Io)?;

    let tmp_path = parent.join(unique_tmp_name(
        final_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("artifact"),
    ));

    let file = tokio::fs::File::create(&tmp_path)
        .await
        .map_err(BeanError::Io)?;
    let mut writer = BufWriter::with_capacity(DOWNLOAD_BUFFER_BYTES, file);
    let mut sha256 = Sha256::new();
    let mut sha1 = Sha1::new();
    let mut stream = resp.bytes_stream();

    let res: Result<(), BeanError> = async {
        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res?;
            sha256.update(&chunk);
            sha1.update(&chunk);
            writer.write_all(&chunk).await.map_err(BeanError::Io)?;
        }
        writer.flush().await.map_err(BeanError::Io)?;
        Ok(())
    }
    .await;

    if let Err(err) = res {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(err);
    }

    let h256 = format_sha256_hex(&sha256.finalize());
    let h1 = format_sha256_hex(&sha1.finalize());
    Ok((tmp_path, h256, h1))
}

async fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<(), BeanError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(BeanError::Io)?;

    let tmp_path = parent.join(unique_tmp_name(
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file"),
    ));

    tokio::fs::write(&tmp_path, bytes)
        .await
        .map_err(BeanError::Io)?;
    if let Err(err) = tokio::fs::rename(&tmp_path, path).await {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return Err(BeanError::Io(err));
    }
    Ok(())
}

/// Abre arquivo do cache em modo estritamente somente-leitura para evitar file-locks no Windows.
pub fn compute_file_sha256_readonly(path: &Path) -> Result<String, BeanError> {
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
    Ok(format_sha256_hex(&hasher.finalize()))
}

fn extract_hex_token(input: &str, expected_len: usize) -> Option<String> {
    input
        .split(|c: char| !c.is_ascii_hexdigit())
        .find(|tok| tok.len() == expected_len && tok.chars().all(|c| c.is_ascii_hexdigit()))
        .map(|tok| tok.to_ascii_lowercase())
}

static CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_tmp_name(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!(".{prefix}.tmp.{}.{nanos}.{seq}", std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn atomic_write_and_readonly_sha256_work() {
        let tmp = tempdir().unwrap();
        let target = tmp.path().join("jars").join("demo.jar");
        atomic_write_bytes(&target, b"hello-jar").await.unwrap();
        let h1 = compute_file_sha256_readonly(&target).unwrap();
        let h2 = compute_file_sha256_readonly(&target).unwrap();
        assert_eq!(h1, h2);
        assert_eq!(h1.len(), 64);
    }

    #[test]
    fn extracts_sha1_and_sha256_checksum_formats() {
        let s1 = "0172931663a09a1fa515567af5fbef00897d3c04";
        assert_eq!(
            extract_hex_token(&format!("{s1}  slf4j-api-2.0.16.jar\n"), 40).as_deref(),
            Some(s1)
        );
        let s256 = "005e57ee860978acfeeff1be2b30f770664fe2b941e9b803c61c76992086d107";
        assert_eq!(extract_hex_token(s256, 64).as_deref(), Some(s256));
    }
}
