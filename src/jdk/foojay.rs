use std::cmp::Ordering;
use std::time::Duration;

use reqwest::Client;
use serde::{Deserialize, Serialize};

use crate::error::BeanError;
use crate::fs_util::{ensure_http_success, extract_sha256_hex};
use crate::jdk::spec::{JdkSpec, compare_versions, strip_build_metadata, version_matches};
use crate::platform::Platform;

pub const DEFAULT_FOOJAY_BASE_URL: &str = "https://api.foojay.io/disco/v3.0";

/// Envelope padrão da API Foojay Disco v3.0.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiResponse<T> {
    pub result: Vec<T>,
}

/// Links de informação e redirecionamento de pacote.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageLinks {
    pub pkg_info_uri: String,
    pub pkg_download_redirect: String,
}

/// Representação de um pacote JDK retornado por `/packages/jdks`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JdkPackage {
    pub id: String,
    pub archive_type: String,
    pub distribution: String,
    pub major_version: u32,
    pub java_version: String,
    pub distribution_version: String,
    pub jdk_version: u32,
    #[serde(default)]
    pub latest_build_available: Option<bool>,
    pub release_status: String,
    #[serde(default)]
    pub term_of_support: Option<String>,
    pub operating_system: String,
    #[serde(default)]
    pub lib_c_type: Option<String>,
    pub architecture: String,
    #[serde(default)]
    pub fpu: Option<String>,
    pub package_type: String,
    pub javafx_bundled: bool,
    pub directly_downloadable: bool,
    pub filename: String,
    pub links: PackageLinks,
    #[serde(default)]
    pub free_use_in_production: Option<bool>,
    #[serde(default)]
    pub tck_tested: Option<String>,
    #[serde(default)]
    pub tck_cert_uri: Option<String>,
    #[serde(default)]
    pub aqavit_certified: Option<String>,
    #[serde(default)]
    pub aqavit_cert_uri: Option<String>,
    #[serde(default)]
    pub size: Option<i64>,
    #[serde(default)]
    pub feature: Vec<String>,
}

impl JdkPackage {
    /// Retorna a versão Java sem metadados de build (`21.0.5+11` -> `21.0.5`).
    pub fn clean_java_version(&self) -> &str {
        strip_build_metadata(&self.java_version)
    }

    /// Tamanho positivo conhecido em bytes (ignora valores negativos como `-1`).
    pub fn known_size(&self) -> Option<u64> {
        self.size.filter(|&s| s > 0).map(|s| s as u64)
    }
}

/// Metadados detalhados obtidos em `GET /ids/{id}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageDetails {
    pub filename: String,
    pub direct_download_uri: String,
    #[serde(default)]
    pub checksum: String,
    #[serde(default)]
    pub checksum_uri: String,
    #[serde(default)]
    pub checksum_type: String,
}

/// Cliente HTTP assíncrono para a Foojay Disco API v3.0.
#[derive(Debug, Clone)]
pub struct FoojayClient {
    http: Client,
    base_url: String,
}

impl FoojayClient {
    pub fn new() -> Result<Self, BeanError> {
        Self::with_base_url(DEFAULT_FOOJAY_BASE_URL)
    }

    pub fn with_base_url(base_url: &str) -> Result<Self, BeanError> {
        let http = Client::builder()
            .tcp_nodelay(true)
            .connect_timeout(Duration::from_secs(15))
            .user_agent(concat!("bean/", env!("CARGO_PKG_VERSION")))
            .build()?;

        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
        })
    }

    pub fn http_client(&self) -> &Client {
        &self.http
    }

    /// Consulta o catálogo de JDKs disponíveis para a plataforma informada.
    pub async fn fetch_catalog(
        &self,
        platform: &Platform,
        distro: Option<&str>,
    ) -> Result<Vec<JdkPackage>, BeanError> {
        let mut query = base_platform_query(platform);
        query.push(("release_status", "ga".to_string()));
        query.push(("latest", "available".to_string()));
        query.push(("directly_downloadable", "true".to_string()));

        if let Some(d) = distro {
            query.push(("distro", d.to_ascii_lowercase()));
        }

        let url = format!("{}/packages/jdks", self.base_url);
        let resp = self.http.get(&url).query(&query).send().await?;
        let resp = ensure_http_success(resp, &url).await?;
        let parsed: ApiResponse<JdkPackage> = resp.json().await?;
        Ok(parsed.result)
    }

    /// Resolve o pacote exato correspondente a `<SPEC>` na API da Foojay.
    pub async fn resolve_package(
        &self,
        spec: &JdkSpec,
        default_distro: &str,
        javafx: bool,
        platform: &Platform,
    ) -> Result<JdkPackage, BeanError> {
        let distro = spec.resolved_distribution(default_distro);
        let mut query = base_platform_query(platform);
        query.push(("release_status", "ga".to_string()));
        query.push(("directly_downloadable", "true".to_string()));
        query.push(("distro", distro.to_string()));
        query.push(("version", spec.version.clone()));

        if spec.is_major_only() {
            query.push(("latest", "available".to_string()));
        }
        if javafx {
            query.push(("javafx_bundled", "true".to_string()));
        }

        let url = format!("{}/packages/jdks", self.base_url);
        let resp = self.http.get(&url).query(&query).send().await?;
        let resp = ensure_http_success(resp, &url).await?;
        let parsed: ApiResponse<JdkPackage> = resp.json().await?;

        let mut candidates: Vec<JdkPackage> = parsed
            .result
            .into_iter()
            .filter(|pkg| {
                pkg.distribution.eq_ignore_ascii_case(distro)
                    && pkg.javafx_bundled == javafx
                    && version_matches(&spec.version, &pkg.java_version)
            })
            .collect();

        if candidates.is_empty() {
            return Err(BeanError::PackageNotFound {
                spec: format!("{distro}@{}", spec.version),
                platform: platform.to_string(),
            });
        }

        candidates.sort_by(compare_package_preference);
        Ok(candidates.remove(0))
    }

    /// Obtém URI direta de download e informações de checksum via `GET /ids/{id}`.
    pub async fn fetch_package_details(&self, id: &str) -> Result<PackageDetails, BeanError> {
        let url = format!("{}/ids/{id}", self.base_url);
        let resp = self.http.get(&url).send().await?;
        let resp = ensure_http_success(resp, &url).await?;
        let mut parsed: ApiResponse<PackageDetails> = resp.json().await?;
        parsed.result.pop().ok_or_else(|| BeanError::PackageNotFound {
            spec: id.to_string(),
            platform: "foojay-id".to_string(),
        })
    }

    /// Resolve o hash SHA-256 esperado usando `checksum` direto ou `checksum_uri`.
    pub async fn resolve_sha256(
        &self,
        details: &PackageDetails,
    ) -> Result<Option<String>, BeanError> {
        let checksum_type = details.checksum_type.trim();
        let is_sha256_type =
            checksum_type.is_empty() || checksum_type.eq_ignore_ascii_case("sha256");

        if is_sha256_type && let Some(hash) = extract_sha256_hex(&details.checksum) {
            return Ok(Some(hash));
        }

        let uri = details.checksum_uri.trim();
        if is_sha256_type && !uri.is_empty() {
            let resp = self.http.get(uri).send().await?;
            if resp.status().is_success() {
                let text = resp.text().await?;
                if let Some(hash) = extract_sha256_hex(&text) {
                    return Ok(Some(hash));
                }
            }
        }

        Ok(None)
    }
}

fn base_platform_query(platform: &Platform) -> Vec<(&'static str, String)> {
    vec![
        ("operating_system", platform.operating_system.clone()),
        ("architecture", platform.architecture.clone()),
        ("lib_c_type", platform.lib_c_type.clone()),
        ("archive_type", platform.archive_type.clone()),
    ]
}

fn compare_package_preference(a: &JdkPackage, b: &JdkPackage) -> Ordering {
    match compare_versions(&b.java_version, &a.java_version) {
        Ordering::Equal => {}
        ord => return ord,
    }

    b.latest_build_available
        .unwrap_or(false)
        .cmp(&a.latest_build_available.unwrap_or(false))
        .then_with(|| b.feature.is_empty().cmp(&a.feature.is_empty()))
        .then_with(|| {
            b.free_use_in_production
                .unwrap_or(false)
                .cmp(&a.free_use_in_production.unwrap_or(false))
        })
        .then_with(|| {
            let is_lts = |p: &JdkPackage| p.term_of_support.as_deref() == Some("lts");
            is_lts(b).cmp(&is_lts(a))
        })
        .then_with(|| a.id.cmp(&b.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_negative_size_and_optional_fields() {
        let json = r#"{
          "result": [
            {
              "id": "abc123",
              "archive_type": "tar.gz",
              "distribution": "zulu",
              "major_version": 26,
              "java_version": "26.0.2.1+1",
              "distribution_version": "26.0.2.1",
              "jdk_version": 26,
              "release_status": "ga",
              "operating_system": "linux",
              "architecture": "x64",
              "package_type": "jdk",
              "javafx_bundled": false,
              "directly_downloadable": true,
              "filename": "zulu.tar.gz",
              "links": {
                "pkg_info_uri": "https://example.com/info",
                "pkg_download_redirect": "https://example.com/dl"
              },
              "size": -1
            }
          ]
        }"#;

        let parsed: ApiResponse<JdkPackage> = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.result.len(), 1);
        assert_eq!(parsed.result[0].size, Some(-1));
        assert_eq!(parsed.result[0].known_size(), None);
        assert_eq!(parsed.result[0].clean_java_version(), "26.0.2.1");
        assert!(parsed.result[0].feature.is_empty());
    }
}
