use std::env;
use std::env::consts::{ARCH, OS};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;

use flate2::read::GzDecoder;
use reqwest::Client;
use serde::Deserialize;
use tar::Archive;
use zip::ZipArchive;

use crate::cli::SelfUpdateArgs;
use crate::config::BeanPaths;
use crate::error::BeanError;
use crate::fs_util::{download_and_verify, ensure_http_success};

const DEFAULT_GITHUB_REPO: &str = "MikaelMenez/bean";

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}

/// Executa `bean self-update [--version <TAG>]`.
pub async fn run(args: SelfUpdateArgs) -> Result<(), BeanError> {
    let paths = BeanPaths::resolve()?;
    paths.ensure_layout()?;

    let target = current_release_target()?;
    let current_exe = resolve_target_executable(&paths)?;
    cleanup_stale_old_binary(&current_exe);

    let repo = env::var("BEAN_REPO")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_GITHUB_REPO.to_string());

    let http = Client::builder()
        .tcp_nodelay(true)
        .connect_timeout(Duration::from_secs(15))
        .user_agent(concat!("bean/", env!("CARGO_PKG_VERSION")))
        .build()?;

    let release = fetch_release_metadata(&http, &repo, args.version.as_deref()).await?;
    let current_ver = env!("CARGO_PKG_VERSION");
    let target_ver = release.tag_name.trim_start_matches('v');

    if args.version.is_none() && target_ver == current_ver {
        println!("O bean já está na versão mais recente ({current_ver}).");
        return Ok(());
    }

    let is_windows = target.contains("windows");
    let archive_name = if is_windows {
        format!("bean-{target}.zip")
    } else {
        format!("bean-{target}.tar.gz")
    };
    let sha_name = format!("{archive_name}.sha256");

    let archive_asset = release
        .assets
        .iter()
        .find(|a| a.name == archive_name)
        .ok_or_else(|| BeanError::ReleaseAssetNotFound {
            tag: release.tag_name.clone(),
            asset: archive_name.clone(),
        })?;
    let sha_asset = release
        .assets
        .iter()
        .find(|a| a.name == sha_name)
        .ok_or_else(|| BeanError::ReleaseAssetNotFound {
            tag: release.tag_name.clone(),
            asset: sha_name.clone(),
        })?;

    let expected_sha = fetch_expected_sha256(&http, &sha_asset.browser_download_url).await?;

    eprintln!(
        "Atualizando bean {} -> {} ({target})...",
        current_ver, release.tag_name
    );

    let archive_path = download_and_verify(
        &http,
        &archive_asset.browser_download_url,
        &archive_name,
        &paths.archives_dir(),
        Some(&expected_sha),
        None,
    )
    .await?;

    let bin_name = if is_windows { "bean.exe" } else { "bean" };
    let target_dir = current_exe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(target_dir).map_err(BeanError::Io)?;

    let staged_new_bin = target_dir.join(format!(".bean-update.{}.tmp", std::process::id()));
    let extract_res = if is_windows {
        extract_binary_from_zip(&archive_path, bin_name, &staged_new_bin)
    } else {
        extract_binary_from_tar_gz(&archive_path, bin_name, &staged_new_bin)
    };
    let _ = fs::remove_file(&archive_path);
    extract_res?;

    replace_executable_safely(&current_exe, &staged_new_bin, cfg!(windows))?;

    println!(
        "bean atualizado com sucesso para {} em {}",
        release.tag_name,
        current_exe.display()
    );
    Ok(())
}

/// Mapeia o par `(OS, ARCH)` atual para o target triple oficial de distribuição do `bean`.
pub fn current_release_target() -> Result<&'static str, BeanError> {
    map_release_target(OS, ARCH)
}

pub fn map_release_target(os: &str, arch: &str) -> Result<&'static str, BeanError> {
    match (os, arch) {
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-musl"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-musl"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("windows", "x86_64") => Ok("x86_64-pc-windows-msvc"),
        ("windows", "aarch64") => Ok("aarch64-pc-windows-msvc"),
        _ => Err(BeanError::UnsupportedReleaseTarget(format!("{os}/{arch}"))),
    }
}

async fn fetch_release_metadata(
    http: &Client,
    repo: &str,
    requested_version: Option<&str>,
) -> Result<GitHubRelease, BeanError> {
    let url = match requested_version {
        Some(v) if !v.trim().is_empty() && v.trim() != "latest" => {
            let trimmed = v.trim();
            let tag = if trimmed.starts_with('v') {
                trimmed.to_string()
            } else {
                format!("v{trimmed}")
            };
            format!("https://api.github.com/repos/{repo}/releases/tags/{tag}")
        }
        _ => format!("https://api.github.com/repos/{repo}/releases/latest"),
    };

    let resp = http
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await?;
    let resp = ensure_http_success(resp, &url).await?;
    let release: GitHubRelease = resp.json().await?;
    Ok(release)
}

async fn fetch_expected_sha256(http: &Client, sha_url: &str) -> Result<String, BeanError> {
    let resp = http.get(sha_url).send().await?;
    let resp = ensure_http_success(resp, sha_url).await?;
    let body = resp.text().await?;
    parse_sha256_text(&body).ok_or_else(|| {
        BeanError::InvalidArchive(format!("Checksum SHA-256 inválido em {sha_url}"))
    })
}

fn parse_sha256_text(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|tok| tok.len() == 64 && tok.chars().all(|c| c.is_ascii_hexdigit()))
        .map(|tok| tok.to_ascii_lowercase())
}

fn resolve_target_executable(paths: &BeanPaths) -> Result<PathBuf, BeanError> {
    if let Ok(exe) = env::current_exe() {
        return Ok(fs::canonicalize(&exe).unwrap_or(exe));
    }
    let bin_name = if cfg!(windows) { "bean.exe" } else { "bean" };
    Ok(paths.root.join("bin").join(bin_name))
}

fn extract_binary_from_tar_gz(
    archive_path: &Path,
    bin_name: &str,
    dest_path: &Path,
) -> Result<(), BeanError> {
    let file = File::open(archive_path).map_err(BeanError::Io)?;
    let dec = GzDecoder::new(file);
    let mut archive = Archive::new(dec);

    let entries = archive.entries().map_err(BeanError::Io)?;
    for entry_res in entries {
        let mut entry = entry_res.map_err(BeanError::Io)?;
        let path = entry.path().map_err(BeanError::Io)?;
        let matches = path.file_name().and_then(|n| n.to_str()) == Some(bin_name);
        if matches && entry.header().entry_type().is_file() {
            let mut out = File::create(dest_path).map_err(BeanError::Io)?;
            std::io::copy(&mut entry, &mut out).map_err(BeanError::Io)?;
            set_unix_executable(dest_path)?;
            return Ok(());
        }
    }

    Err(BeanError::InvalidArchive(format!(
        "Binário '{bin_name}' não encontrado em {}",
        archive_path.display()
    )))
}

fn extract_binary_from_zip(
    archive_path: &Path,
    bin_name: &str,
    dest_path: &Path,
) -> Result<(), BeanError> {
    let file = File::open(archive_path).map_err(BeanError::Io)?;
    let mut archive = ZipArchive::new(file).map_err(|e| BeanError::ZipPackage {
        context: archive_path.display().to_string(),
        message: e.to_string(),
    })?;

    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).map_err(|e| BeanError::ZipPackage {
            context: archive_path.display().to_string(),
            message: e.to_string(),
        })?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().replace('\\', "/");
        let file_name = name.rsplit('/').next().unwrap_or("");
        if file_name.eq_ignore_ascii_case(bin_name) {
            let mut out = File::create(dest_path).map_err(BeanError::Io)?;
            std::io::copy(&mut entry, &mut out).map_err(BeanError::Io)?;
            return Ok(());
        }
    }

    Err(BeanError::InvalidArchive(format!(
        "Binário '{bin_name}' não encontrado em {}",
        archive_path.display()
    )))
}

/// Substitui o executável atual com segurança:
/// - No Unix: `rename` atômico sobrescreve o binário em execução.
/// - No Windows: renomeia o executável em uso para `<exe>.old` antes de mover o novo binário.
pub fn replace_executable_safely(
    current_exe: &Path,
    staged_new_bin: &Path,
    is_windows: bool,
) -> Result<(), BeanError> {
    if is_windows {
        let old_exe = old_backup_path(current_exe);
        if old_exe.exists() {
            let _ = fs::remove_file(&old_exe);
        }
        if current_exe.exists() {
            fs::rename(current_exe, &old_exe).map_err(BeanError::Io)?;
        }
        if let Err(err) = fs::rename(staged_new_bin, current_exe) {
            let _ = fs::rename(&old_exe, current_exe);
            let _ = fs::remove_file(staged_new_bin);
            return Err(BeanError::Io(err));
        }
    } else {
        set_unix_executable(staged_new_bin)?;
        if let Err(err) = fs::rename(staged_new_bin, current_exe) {
            let _ = fs::remove_file(staged_new_bin);
            return Err(BeanError::Io(err));
        }
    }
    Ok(())
}

fn old_backup_path(exe_path: &Path) -> PathBuf {
    let mut os = exe_path.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

fn cleanup_stale_old_binary(current_exe: &Path) {
    let old = old_backup_path(current_exe);
    if old.exists() {
        let _ = fs::remove_file(old);
    }
}

#[cfg(unix)]
fn set_unix_executable(path: &Path) -> Result<(), BeanError> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path).map_err(BeanError::Io)?.permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).map_err(BeanError::Io)?;
    Ok(())
}

#[cfg(not(unix))]
fn set_unix_executable(_path: &Path) -> Result<(), BeanError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;

    #[test]
    fn maps_all_six_release_targets() {
        assert_eq!(
            map_release_target("linux", "x86_64").unwrap(),
            "x86_64-unknown-linux-musl"
        );
        assert_eq!(
            map_release_target("linux", "aarch64").unwrap(),
            "aarch64-unknown-linux-musl"
        );
        assert_eq!(
            map_release_target("macos", "x86_64").unwrap(),
            "x86_64-apple-darwin"
        );
        assert_eq!(
            map_release_target("macos", "aarch64").unwrap(),
            "aarch64-apple-darwin"
        );
        assert_eq!(
            map_release_target("windows", "x86_64").unwrap(),
            "x86_64-pc-windows-msvc"
        );
        assert_eq!(
            map_release_target("windows", "aarch64").unwrap(),
            "aarch64-pc-windows-msvc"
        );
    }

    #[test]
    fn extracts_zip_and_replaces_binary_with_windows_old_backup() {
        let tmp = tempdir().unwrap();
        let zip_path = tmp.path().join("bean-x86_64-pc-windows-msvc.zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("bean.exe", opts).unwrap();
            zw.write_all(b"new-bean-exe").unwrap();
            zw.finish().unwrap();
        }

        let current_exe = tmp.path().join("bean.exe");
        fs::write(&current_exe, b"old-bean-exe").unwrap();

        let staged = tmp.path().join(".bean-update.tmp");
        extract_binary_from_zip(&zip_path, "bean.exe", &staged).unwrap();
        replace_executable_safely(&current_exe, &staged, true).unwrap();

        assert_eq!(fs::read(&current_exe).unwrap(), b"new-bean-exe");
        assert_eq!(fs::read(old_backup_path(&current_exe)).unwrap(), b"old-bean-exe");
    }

    #[test]
    fn parses_sha256_file_content() {
        let hash = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(
            parse_sha256_text(&format!("{hash}  bean-x86_64-unknown-linux-musl.tar.gz\n"))
                .as_deref(),
            Some(hash)
        );
    }
}
