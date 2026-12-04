use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use reqwest::Client;
use serde::Deserialize;

use crate::error::BeanError;
use crate::fs_util::{ensure_http_success, extract_sha256_for_filename};
use crate::tools::spec::{ToolKind, compare_tool_versions};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Artefato resolvido pronto para download e validação.
#[derive(Debug, Clone)]
pub struct ToolAsset {
    pub version: String,
    pub filename: String,
    pub archive_cache_name: String,
    pub download_url: String,
    pub checksum_url: Option<String>,
    pub checksum_target_filename: String,
    pub is_uberjar_fallback: bool,
}

/// Abstração de fonte de distribuição de ferramentas standalone por SO/arquitetura.
pub trait ToolProvider: Send + Sync {
    fn kind(&self) -> ToolKind;

    fn list_versions<'a>(&'a self, client: &'a Client)
    -> BoxFuture<'a, Result<Vec<String>, BeanError>>;

    fn resolve_asset<'a>(
        &'a self,
        client: &'a Client,
        target_os: &'a str,
        target_arch: &'a str,
        version: Option<&'a str>,
    ) -> BoxFuture<'a, Result<ToolAsset, BeanError>>;
}

/// Retorna o `ToolProvider` correspondente à ferramenta solicitada.
pub fn provider_for(tool: ToolKind) -> Box<dyn ToolProvider> {
    match tool {
        ToolKind::Kotlin => Box::new(KotlinProvider::default()),
        ToolKind::Scala => Box::new(ScalaProvider::default()),
        ToolKind::Groovy => Box::new(GroovyProvider::default()),
        ToolKind::Clojure => Box::new(ClojureProvider::default()),
    }
}

/// Cria um cliente HTTP configurado para APIs do GitHub e JFrog (`User-Agent: bean-cli`).
pub fn build_tools_http_client() -> Result<Client, BeanError> {
    Client::builder()
        .tcp_nodelay(true)
        .connect_timeout(Duration::from_secs(15))
        .user_agent("bean-cli")
        .build()
        .map_err(BeanError::Network)
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug, Clone, Deserialize)]
struct GitHubTag {
    name: String,
}

async fn fetch_github_releases(
    client: &Client,
    repo: &str,
    per_page: usize,
) -> Result<Vec<GitHubRelease>, BeanError> {
    let url = format!("https://api.github.com/repos/{repo}/releases?per_page={per_page}");
    let resp = client.get(&url).send().await?;
    let resp = ensure_http_success(resp, &url).await?;
    resp.json().await.map_err(BeanError::Network)
}

async fn fetch_github_release_by_tag(
    client: &Client,
    repo: &str,
    tag: &str,
) -> Result<Option<GitHubRelease>, BeanError> {
    let url = format!("https://api.github.com/repos/{repo}/releases/tags/{tag}");
    let resp = client.get(&url).send().await?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let resp = ensure_http_success(resp, &url).await?;
    let rel: GitHubRelease = resp.json().await?;
    Ok(Some(rel))
}

/// Baixa o conteúdo de `checksum_url` e extrai o SHA-256 esperado para `target_filename`.
pub async fn fetch_expected_sha256(
    client: &Client,
    asset: &ToolAsset,
) -> Result<Option<String>, BeanError> {
    let Some(url) = &asset.checksum_url else {
        return Ok(None);
    };
    let resp = client.get(url).send().await?;
    if !resp.status().is_success() {
        return Ok(None);
    }
    let text = resp.text().await?;
    Ok(extract_sha256_for_filename(
        &text,
        &asset.checksum_target_filename,
    ))
}

// ---------------------------------------------------------------------------
// Kotlin (`JetBrains/kotlin`)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct KotlinProvider;

impl ToolProvider for KotlinProvider {
    fn kind(&self) -> ToolKind {
        ToolKind::Kotlin
    }

    fn list_versions<'a>(
        &'a self,
        client: &'a Client,
    ) -> BoxFuture<'a, Result<Vec<String>, BeanError>> {
        Box::pin(async move {
            let releases = fetch_github_releases(client, "JetBrains/kotlin", 60).await?;
            let mut versions: Vec<String> = releases
                .into_iter()
                .filter(|r| !r.prerelease && !r.draft)
                .filter(|r| {
                    let ver = r.tag_name.trim_start_matches('v');
                    let expected = format!("kotlin-compiler-{ver}.zip");
                    r.assets.iter().any(|a| a.name == expected)
                })
                .map(|r| r.tag_name.trim_start_matches('v').to_string())
                .collect();

            versions.sort_by(|a, b| compare_tool_versions(b, a));
            versions.dedup();
            Ok(versions)
        })
    }

    fn resolve_asset<'a>(
        &'a self,
        client: &'a Client,
        target_os: &'a str,
        target_arch: &'a str,
        version: Option<&'a str>,
    ) -> BoxFuture<'a, Result<ToolAsset, BeanError>> {
        Box::pin(async move {
            let release = match version {
                None => {
                    let releases = fetch_github_releases(client, "JetBrains/kotlin", 30).await?;
                    releases
                        .into_iter()
                        .filter(|r| !r.prerelease && !r.draft)
                        .find(|r| {
                            let ver = r.tag_name.trim_start_matches('v');
                            let expected = format!("kotlin-compiler-{ver}.zip");
                            r.assets.iter().any(|a| a.name == expected)
                        })
                        .ok_or_else(|| BeanError::ToolReleaseNotFound {
                            tool: "kotlin".to_string(),
                            spec: "latest".to_string(),
                            platform: format!("{target_os}/{target_arch}"),
                        })?
                }
                Some(ver) => {
                    let clean = ver.trim_start_matches('v');
                    let v_tag = format!("v{clean}");
                    match fetch_github_release_by_tag(client, "JetBrains/kotlin", &v_tag).await? {
                        Some(rel) => rel,
                        None => fetch_github_release_by_tag(client, "JetBrains/kotlin", clean)
                            .await?
                            .ok_or_else(|| BeanError::ToolReleaseNotFound {
                                tool: "kotlin".to_string(),
                                spec: ver.to_string(),
                                platform: format!("{target_os}/{target_arch}"),
                            })?,
                    }
                }
            };

            let ver = release.tag_name.trim_start_matches('v').to_string();
            let filename = format!("kotlin-compiler-{ver}.zip");
            let pkg_asset = release
                .assets
                .iter()
                .find(|a| a.name == filename)
                .ok_or_else(|| BeanError::ToolReleaseNotFound {
                    tool: "kotlin".to_string(),
                    spec: ver.clone(),
                    platform: format!("{target_os}/{target_arch}"),
                })?;

            let sha_name = format!("{filename}.sha256");
            let checksum_url = release
                .assets
                .iter()
                .find(|a| a.name == sha_name)
                .map(|a| a.browser_download_url.clone());

            Ok(ToolAsset {
                version: ver,
                archive_cache_name: filename.clone(),
                checksum_target_filename: filename.clone(),
                filename,
                download_url: pkg_asset.browser_download_url.clone(),
                checksum_url,
                is_uberjar_fallback: false,
            })
        })
    }
}

// ---------------------------------------------------------------------------
// Scala 3 (`scala/scala3`)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct ScalaProvider;

impl ToolProvider for ScalaProvider {
    fn kind(&self) -> ToolKind {
        ToolKind::Scala
    }

    fn list_versions<'a>(
        &'a self,
        client: &'a Client,
    ) -> BoxFuture<'a, Result<Vec<String>, BeanError>> {
        Box::pin(async move {
            let releases = fetch_github_releases(client, "scala/scala3", 60).await?;
            let mut versions: Vec<String> = releases
                .into_iter()
                .filter(|r| !r.prerelease && !r.draft)
                .map(|r| r.tag_name.trim_start_matches('v').to_string())
                .collect();

            versions.sort_by(|a, b| compare_tool_versions(b, a));
            versions.dedup();
            Ok(versions)
        })
    }

    fn resolve_asset<'a>(
        &'a self,
        client: &'a Client,
        target_os: &'a str,
        target_arch: &'a str,
        version: Option<&'a str>,
    ) -> BoxFuture<'a, Result<ToolAsset, BeanError>> {
        Box::pin(async move {
            let release = match version {
                None => {
                    let releases = fetch_github_releases(client, "scala/scala3", 30).await?;
                    releases
                        .into_iter()
                        .find(|r| !r.prerelease && !r.draft)
                        .ok_or_else(|| BeanError::ToolReleaseNotFound {
                            tool: "scala".to_string(),
                            spec: "latest".to_string(),
                            platform: format!("{target_os}/{target_arch}"),
                        })?
                }
                Some(ver) => {
                    let clean = ver.trim_start_matches('v');
                    match fetch_github_release_by_tag(client, "scala/scala3", clean).await? {
                        Some(rel) => rel,
                        None => {
                            let v_tag = format!("v{clean}");
                            fetch_github_release_by_tag(client, "scala/scala3", &v_tag)
                                .await?
                                .ok_or_else(|| BeanError::ToolReleaseNotFound {
                                    tool: "scala".to_string(),
                                    spec: ver.to_string(),
                                    platform: format!("{target_os}/{target_arch}"),
                                })?
                        }
                    }
                }
            };

            let ver = release.tag_name.trim_start_matches('v').to_string();
            let candidates = scala_asset_candidates(&ver, target_os, target_arch);

            let pkg_asset = candidates
                .iter()
                .find_map(|name| release.assets.iter().find(|a| &a.name == name))
                .ok_or_else(|| BeanError::ToolReleaseNotFound {
                    tool: "scala".to_string(),
                    spec: ver.clone(),
                    platform: format!("{target_os}/{target_arch}"),
                })?;

            let sha_name = format!("{}.sha256", pkg_asset.name);
            let checksum_url = release
                .assets
                .iter()
                .find(|a| a.name == sha_name)
                .or_else(|| release.assets.iter().find(|a| a.name == "sha256sum.txt"))
                .map(|a| a.browser_download_url.clone());

            Ok(ToolAsset {
                version: ver,
                archive_cache_name: pkg_asset.name.clone(),
                checksum_target_filename: pkg_asset.name.clone(),
                filename: pkg_asset.name.clone(),
                download_url: pkg_asset.browser_download_url.clone(),
                checksum_url,
                is_uberjar_fallback: false,
            })
        })
    }
}

fn scala_asset_candidates(ver: &str, target_os: &str, target_arch: &str) -> Vec<String> {
    if target_os == "windows" {
        vec![
            format!("scala3-{ver}.zip"),
            format!("scala3-{ver}-x86_64-pc-win32.zip"),
        ]
    } else {
        let arch_triple = match (target_os, target_arch) {
            ("linux", "aarch64") => Some("aarch64-pc-linux"),
            ("linux", _) => Some("x86_64-pc-linux"),
            ("macos", "aarch64") => Some("aarch64-apple-darwin"),
            ("macos", _) => Some("x86_64-apple-darwin"),
            _ => None,
        };
        let mut names = vec![format!("scala3-{ver}.tar.gz")];
        if let Some(triple) = arch_triple {
            names.push(format!("scala3-{ver}-{triple}.tar.gz"));
        }
        names
    }
}

// ---------------------------------------------------------------------------
// Groovy (`apache/groovy` tags + JFrog binary archive)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct GroovyProvider;

impl ToolProvider for GroovyProvider {
    fn kind(&self) -> ToolKind {
        ToolKind::Groovy
    }

    fn list_versions<'a>(
        &'a self,
        client: &'a Client,
    ) -> BoxFuture<'a, Result<Vec<String>, BeanError>> {
        Box::pin(async move {
            let url = "https://api.github.com/repos/apache/groovy/tags?per_page=100";
            let resp = client.get(url).send().await?;
            let resp = ensure_http_success(resp, url).await?;
            let tags: Vec<GitHubTag> = resp.json().await?;

            let mut versions: Vec<String> = tags
                .into_iter()
                .filter_map(|t| parse_groovy_tag(&t.name))
                .collect();

            versions.sort_by(|a, b| compare_tool_versions(b, a));
            versions.dedup();
            Ok(versions)
        })
    }

    fn resolve_asset<'a>(
        &'a self,
        client: &'a Client,
        target_os: &'a str,
        target_arch: &'a str,
        version: Option<&'a str>,
    ) -> BoxFuture<'a, Result<ToolAsset, BeanError>> {
        Box::pin(async move {
            let ver = match version {
                Some(v) => v.trim_start_matches('v').to_string(),
                None => {
                    let versions = self.list_versions(client).await?;
                    // Seleciona a versão estável mais recente que possua artefato publicado no JFrog.
                    let mut chosen = None;
                    for candidate in versions.into_iter().take(10) {
                        let url = groovy_zip_url(&candidate);
                        if let Ok(resp) = client.head(&url).send().await
                            && resp.status().is_success()
                        {
                            chosen = Some(candidate);
                            break;
                        }
                    }
                    chosen.ok_or_else(|| BeanError::ToolReleaseNotFound {
                        tool: "groovy".to_string(),
                        spec: "latest".to_string(),
                        platform: format!("{target_os}/{target_arch}"),
                    })?
                }
            };

            let download_url = groovy_zip_url(&ver);
            let head = client.head(&download_url).send().await?;
            if !head.status().is_success() {
                return Err(BeanError::ToolReleaseNotFound {
                    tool: "groovy".to_string(),
                    spec: ver,
                    platform: format!("{target_os}/{target_arch}"),
                });
            }

            let filename = format!("apache-groovy-binary-{ver}.zip");
            let checksum_url = Some(format!("{download_url}.sha256"));

            Ok(ToolAsset {
                version: ver,
                archive_cache_name: filename.clone(),
                checksum_target_filename: filename.clone(),
                filename,
                download_url,
                checksum_url,
                is_uberjar_fallback: false,
            })
        })
    }
}

fn groovy_zip_url(ver: &str) -> String {
    format!(
        "https://groovy.jfrog.io/artifactory/dist-release-local/groovy-zips/apache-groovy-binary-{ver}.zip"
    )
}

/// Converte tags como `GROOVY_4_0_24` -> `Some("4.0.24")`, ignorando `ALPHA`/`BETA`/`RC`.
pub fn parse_groovy_tag(tag: &str) -> Option<String> {
    let rest = tag.strip_prefix("GROOVY_")?;
    let upper = rest.to_ascii_uppercase();
    if upper.contains("RC") || upper.contains("BETA") || upper.contains("ALPHA") || upper.contains("_M")
    {
        return None;
    }
    let parts: Vec<&str> = rest.split('_').collect();
    if parts.len() < 3 || !parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    Some(parts.join("."))
}

// ---------------------------------------------------------------------------
// Clojure CLI (`clojure/brew-install`)
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct ClojureProvider;

impl ToolProvider for ClojureProvider {
    fn kind(&self) -> ToolKind {
        ToolKind::Clojure
    }

    fn list_versions<'a>(
        &'a self,
        client: &'a Client,
    ) -> BoxFuture<'a, Result<Vec<String>, BeanError>> {
        Box::pin(async move {
            let releases = fetch_github_releases(client, "clojure/brew-install", 60).await?;
            let mut versions: Vec<String> = releases
                .into_iter()
                .filter(|r| !r.prerelease && !r.draft)
                .map(|r| r.tag_name.trim_start_matches('v').to_string())
                .collect();

            versions.sort_by(|a, b| compare_tool_versions(b, a));
            versions.dedup();
            Ok(versions)
        })
    }

    fn resolve_asset<'a>(
        &'a self,
        client: &'a Client,
        target_os: &'a str,
        target_arch: &'a str,
        version: Option<&'a str>,
    ) -> BoxFuture<'a, Result<ToolAsset, BeanError>> {
        Box::pin(async move {
            let release = match version {
                None => {
                    let releases = fetch_github_releases(client, "clojure/brew-install", 30).await?;
                    releases
                        .into_iter()
                        .find(|r| !r.prerelease && !r.draft)
                        .ok_or_else(|| BeanError::ToolReleaseNotFound {
                            tool: "clojure".to_string(),
                            spec: "latest".to_string(),
                            platform: format!("{target_os}/{target_arch}"),
                        })?
                }
                Some(ver) => {
                    let clean = ver.trim_start_matches('v');
                    fetch_github_release_by_tag(client, "clojure/brew-install", clean)
                        .await?
                        .ok_or_else(|| BeanError::ToolReleaseNotFound {
                            tool: "clojure".to_string(),
                            spec: ver.to_string(),
                            platform: format!("{target_os}/{target_arch}"),
                        })?
                }
            };

            let ver = release.tag_name.trim_start_matches('v').to_string();
            let (pkg_asset, is_uberjar_fallback) = if target_os == "windows" {
                let ver_zip = format!("clojure-tools-{ver}.zip");
                let ver_jar = format!("clojure-tools-{ver}.jar");
                if let Some(a) = release
                    .assets
                    .iter()
                    .find(|a| a.name == ver_zip || a.name == "clojure-tools.zip")
                {
                    (a, false)
                } else if let Some(a) = release.assets.iter().find(|a| a.name == ver_jar) {
                    (a, true)
                } else {
                    return Err(BeanError::ToolReleaseNotFound {
                        tool: "clojure".to_string(),
                        spec: ver,
                        platform: format!("{target_os}/{target_arch}"),
                    });
                }
            } else {
                let tar_name = format!("clojure-tools-{ver}.tar.gz");
                let asset = release
                    .assets
                    .iter()
                    .find(|a| a.name == tar_name)
                    .ok_or_else(|| BeanError::ToolReleaseNotFound {
                        tool: "clojure".to_string(),
                        spec: ver.clone(),
                        platform: format!("{target_os}/{target_arch}"),
                    })?;
                (asset, false)
            };

            let sha_name = format!("{}.sha256", pkg_asset.name);
            let checksum_url = release
                .assets
                .iter()
                .find(|a| a.name == sha_name)
                .map(|a| a.browser_download_url.clone());

            let archive_cache_name = if pkg_asset.name == "clojure-tools.zip" {
                format!("clojure-tools-{ver}.zip")
            } else {
                pkg_asset.name.clone()
            };

            Ok(ToolAsset {
                version: ver,
                filename: pkg_asset.name.clone(),
                archive_cache_name,
                download_url: pkg_asset.browser_download_url.clone(),
                checksum_url,
                checksum_target_filename: pkg_asset.name.clone(),
                is_uberjar_fallback,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_groovy_release_tags_and_skips_prereleases() {
        assert_eq!(parse_groovy_tag("GROOVY_4_0_24").as_deref(), Some("4.0.24"));
        assert_eq!(parse_groovy_tag("GROOVY_6_0_1").as_deref(), Some("6.0.1"));
        assert_eq!(parse_groovy_tag("GROOVY_6_0_0_RC_3"), None);
        assert_eq!(parse_groovy_tag("GROOVY_6_0_0_BETA_1"), None);
        assert_eq!(parse_groovy_tag("GROOVY_6_0_0_ALPHA_2"), None);
    }

    #[test]
    fn scala_selects_tar_on_unix_and_zip_on_windows() {
        let unix = scala_asset_candidates("3.5.2", "linux", "x64");
        assert!(unix.contains(&"scala3-3.5.2.tar.gz".to_string()));
        assert!(!unix.iter().any(|n| n.ends_with(".zip")));

        let win = scala_asset_candidates("3.5.2", "windows", "x64");
        assert_eq!(win[0], "scala3-3.5.2.zip");
    }
}
