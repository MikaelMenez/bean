use std::fs::{self, File};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use futures_util::StreamExt;
use indicatif::{ProgressBar, ProgressStyle};
use reqwest::{Client, Response, StatusCode};
use sha2::{Digest, Sha256};
use tar::Archive;
use tokio::io::{AsyncWriteExt, BufWriter};
use zip::ZipArchive;

use crate::cli::ShellKind;
use crate::error::BeanError;

const DOWNLOAD_BUFFER_BYTES: usize = 128 * 1024;

/// RAII guard que remove o diretório temporário de staging se a extração falhar antes do rename atômico.
struct StagingGuard {
    path: PathBuf,
    disarmed: bool,
}

impl StagingGuard {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            disarmed: false,
        }
    }

    fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for StagingGuard {
    fn drop(&mut self) {
        if !self.disarmed && self.path.exists() {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

pub fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn link_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Cria ou atualiza um symlink (Unix) ou NTFS Junction Point (Windows) apontando `link_path` -> `target_dir`.
pub fn create_dir_link(target_dir: &Path, link_path: &Path) -> Result<(), BeanError> {
    if let Some(parent) = link_path.parent() {
        fs::create_dir_all(parent).map_err(BeanError::Io)?;
    }

    #[cfg(unix)]
    {
        let parent = link_path.parent().unwrap_or_else(|| Path::new("."));
        let tmp_link = parent.join(format!(
            ".{}.tmp.{}",
            link_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("link"),
            std::process::id()
        ));
        if link_exists(&tmp_link) {
            let _ = fs::remove_file(&tmp_link);
        }
        std::os::unix::fs::symlink(target_dir, &tmp_link).map_err(BeanError::Io)?;
        fs::rename(&tmp_link, link_path).map_err(BeanError::Io)?;
    }

    #[cfg(windows)]
    {
        remove_dir_link(link_path)?;
        junction::create(target_dir, link_path).map_err(BeanError::Io)?;
    }

    Ok(())
}

/// Remove um symlink (Unix) ou NTFS Junction Point (Windows) sem remover o conteúdo do diretório alvo.
pub fn remove_dir_link(link_path: &Path) -> Result<(), BeanError> {
    let Ok(meta) = fs::symlink_metadata(link_path) else {
        return Ok(());
    };

    #[cfg(unix)]
    {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            fs::remove_file(link_path).map_err(BeanError::Io)?;
        } else {
            fs::remove_dir(link_path).map_err(BeanError::Io)?;
        }
    }

    #[cfg(windows)]
    {
        if junction::exists(link_path).unwrap_or(false) {
            junction::delete(link_path).map_err(BeanError::Io)?;
        } else if meta.is_dir() || meta.file_type().is_symlink() {
            if fs::remove_dir(link_path).is_err() {
                fs::remove_file(link_path).map_err(BeanError::Io)?;
            }
        } else {
            fs::remove_file(link_path).map_err(BeanError::Io)?;
        }
    }

    Ok(())
}

/// Verifica o status HTTP de uma resposta, tratando rate limit e erros com mensagens claras.
pub async fn ensure_http_success(resp: Response, url: &str) -> Result<Response, BeanError> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }

    if status == StatusCode::TOO_MANY_REQUESTS
        || (status == StatusCode::FORBIDDEN
            && resp
                .headers()
                .get("x-ratelimit-remaining")
                .and_then(|v| v.to_str().ok())
                == Some("0"))
        || status == StatusCode::SERVICE_UNAVAILABLE
    {
        let retry_after = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .map(|s| format!("Tente novamente após {s}s."))
            .unwrap_or_else(|| "Aguarde alguns instantes e tente novamente.".to_string());
        return Err(BeanError::RateLimited {
            status: status.as_u16(),
            hint: retry_after,
        });
    }

    let body = resp.text().await.unwrap_or_default();
    let snippet: String = body.chars().take(240).collect();
    Err(BeanError::HttpStatus {
        status: status.as_u16(),
        url: url.to_string(),
        body: snippet,
    })
}

/// Baixa um pacote por streaming assíncrono com buffer de 128 KB, barra de progresso e validação SHA-256.
pub async fn download_and_verify(
    http: &Client,
    url: &str,
    archive_filename: &str,
    archives_dir: &Path,
    expected_sha256: Option<&str>,
    fallback_size: Option<u64>,
) -> Result<PathBuf, BeanError> {
    fs::create_dir_all(archives_dir).map_err(BeanError::Io)?;
    let part_path = archives_dir.join(format!("{archive_filename}.part"));
    let final_path = archives_dir.join(archive_filename);

    if part_path.exists() {
        let _ = fs::remove_file(&part_path);
    }

    let response = http.get(url).send().await?;
    let response = ensure_http_success(response, url).await?;

    let total_size = response.content_length().or(fallback_size);
    let pb = create_download_progress_bar(archive_filename, total_size);

    let file = tokio::fs::File::create(&part_path)
        .await
        .map_err(BeanError::Io)?;
    let mut writer = BufWriter::with_capacity(DOWNLOAD_BUFFER_BYTES, file);
    let mut hasher = Sha256::new();
    let mut stream = response.bytes_stream();

    let download_res: Result<(), BeanError> = async {
        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res?;
            hasher.update(&chunk);
            writer.write_all(&chunk).await.map_err(BeanError::Io)?;
            pb.inc(chunk.len() as u64);
        }
        writer.flush().await.map_err(BeanError::Io)?;
        Ok(())
    }
    .await;

    if let Err(err) = download_res {
        pb.abandon_with_message("Falha no download");
        let _ = fs::remove_file(&part_path);
        return Err(err);
    }

    pb.finish_and_clear();
    eprintln!("Download concluído: {archive_filename}");

    if let Some(expected) = expected_sha256 {
        let actual = format_sha256_hex(&hasher.finalize());
        if !actual.eq_ignore_ascii_case(expected) {
            let _ = fs::remove_file(&part_path);
            return Err(BeanError::ChecksumMismatch {
                filename: archive_filename.to_string(),
                expected: expected.to_ascii_lowercase(),
                actual,
            });
        }
    }

    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    tokio::fs::rename(&part_path, &final_path)
        .await
        .map_err(BeanError::Io)?;
    Ok(final_path)
}

/// Extrai `.tar.gz` ou `.zip` em diretório temporário de staging no mesmo volume,
/// remove o diretório raiz redundante e move atomicamente via `tokio::fs::rename` para `final_dest`.
pub async fn extract_archive_atomically(
    archive_path: &Path,
    staging_parent: &Path,
    final_dest: &Path,
    force_exec_bins: bool,
) -> Result<PathBuf, BeanError> {
    let archive_path = archive_path.to_path_buf();
    let staging_parent = staging_parent.to_path_buf();
    let final_dest_clone = final_dest.to_path_buf();

    if let Some(parent) = final_dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(BeanError::Io)?;
    }

    let (staging_dir, source_root) = tokio::task::spawn_blocking(move || {
        extract_to_staging(
            &archive_path,
            &staging_parent,
            &final_dest_clone,
            force_exec_bins,
        )
    })
    .await
    .map_err(|e| BeanError::Io(io::Error::other(format!("Erro na tarefa de extração: {e}"))))??;

    let mut guard = StagingGuard::new(staging_dir.clone());
    if final_dest.exists() {
        return Err(BeanError::Io(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("Destino já existe: {}", final_dest.display()),
        )));
    }

    tokio::fs::rename(&source_root, final_dest)
        .await
        .map_err(BeanError::Io)?;

    if source_root == staging_dir {
        guard.disarm();
    }

    Ok(final_dest.to_path_buf())
}

fn extract_to_staging(
    archive_path: &Path,
    staging_parent: &Path,
    final_dest: &Path,
    force_exec_bins: bool,
) -> Result<(PathBuf, PathBuf), BeanError> {
    fs::create_dir_all(staging_parent).map_err(BeanError::Io)?;

    if final_dest.exists() {
        return Err(BeanError::Io(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("Destino já existe: {}", final_dest.display()),
        )));
    }

    let unique = format!(".extract-{}-{}", std::process::id(), unix_now_nanos());
    let staging_dir = staging_parent.join(unique);
    fs::create_dir_all(&staging_dir).map_err(BeanError::Io)?;
    let mut guard = StagingGuard::new(staging_dir.clone());

    let filename = archive_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if filename.ends_with(".tar.gz") || filename.ends_with(".tgz") {
        extract_tar_gz(archive_path, &staging_dir)?;
    } else if filename.ends_with(".zip") {
        extract_zip(archive_path, &staging_dir)?;
    } else {
        return Err(BeanError::UnsupportedArchive(filename));
    }

    let source_root = find_stripped_root(&staging_dir)?;
    if force_exec_bins {
        ensure_unix_bin_permissions(&source_root)?;
    }

    guard.disarm();
    Ok((staging_dir, source_root))
}

/// Garante permissão `0o755` (`rwxr-xr-x`) em arquivos dentro de `bin/` (e `libexec/`) em Unix.
pub fn ensure_unix_bin_permissions(root: &Path) -> Result<(), BeanError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for subdir in ["bin", "libexec"] {
            let dir = root.join(subdir);
            if !dir.is_dir() {
                continue;
            }
            for entry in fs::read_dir(&dir).map_err(BeanError::Io)? {
                let entry = entry.map_err(BeanError::Io)?;
                let path = entry.path();
                if path.is_file() {
                    let meta = fs::metadata(&path).map_err(BeanError::Io)?;
                    let mode = meta.permissions().mode();
                    if mode & 0o111 != 0o111 {
                        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
                            .map_err(BeanError::Io)?;
                    }
                }
            }
        }
    }
    #[cfg(not(unix))]
    let _ = root;
    Ok(())
}

fn extract_tar_gz(archive_path: &Path, dest: &Path) -> Result<(), BeanError> {
    let file = File::open(archive_path).map_err(BeanError::Io)?;
    let gz = GzDecoder::new(file);
    let mut archive = Archive::new(gz);
    archive.set_preserve_permissions(true);
    archive.set_unpack_xattrs(false);

    for entry in archive.entries().map_err(BeanError::Io)? {
        let mut entry = entry.map_err(BeanError::Io)?;
        let rel_path = entry.path().map_err(BeanError::Io)?.into_owned();
        validate_relative_path(&rel_path)?;

        let out_path = dest.join(&rel_path);
        let entry_type = entry.header().entry_type();
        if (entry_type.is_symlink() || entry_type.is_hard_link())
            && let Ok(Some(link_target)) = entry.link_name()
        {
            validate_symlink_target(&rel_path, &link_target)?;
        }

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(BeanError::Io)?;
        }
        entry.unpack(&out_path).map_err(BeanError::Io)?;
    }

    Ok(())
}

fn extract_zip(archive_path: &Path, dest: &Path) -> Result<(), BeanError> {
    let file = File::open(archive_path).map_err(BeanError::Io)?;
    let mut archive =
        ZipArchive::new(file).map_err(|e| BeanError::InvalidArchive(e.to_string()))?;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| BeanError::InvalidArchive(e.to_string()))?;
        let Some(rel_path) = entry.enclosed_name() else {
            return Err(BeanError::InvalidArchive(format!(
                "Caminho inseguro no zip: {}",
                entry.name()
            )));
        };

        let out_path = dest.join(rel_path);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(BeanError::Io)?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(BeanError::Io)?;
            }
            let mut outfile = File::create(&out_path).map_err(BeanError::Io)?;
            io::copy(&mut entry, &mut outfile).map_err(BeanError::Io)?;

            #[cfg(unix)]
            if let Some(mode) = entry.unix_mode() {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(mode));
            }
        }
    }

    Ok(())
}

fn validate_relative_path(path: &Path) -> Result<(), BeanError> {
    for comp in path.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(BeanError::InvalidArchive(format!(
                    "Caminho inseguro no pacote: {}",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

fn validate_symlink_target(link_rel_path: &Path, target: &Path) -> Result<(), BeanError> {
    if target.is_absolute() {
        return Err(BeanError::InvalidArchive(format!(
            "Symlink absoluto não permitido: {}",
            target.display()
        )));
    }
    let mut depth: isize = link_rel_path
        .parent()
        .map(|p| {
            p.components()
                .filter(|c| matches!(c, Component::Normal(_)))
                .count() as isize
        })
        .unwrap_or(0);
    for comp in target.components() {
        match comp {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return Err(BeanError::InvalidArchive(format!(
                        "Symlink escapa o diretório de extração: {}",
                        target.display()
                    )));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(BeanError::InvalidArchive(format!(
                    "Symlink inválido: {}",
                    target.display()
                )));
            }
        }
    }
    Ok(())
}

fn find_stripped_root(staging_dir: &Path) -> Result<PathBuf, BeanError> {
    let entries: Vec<PathBuf> = fs::read_dir(staging_dir)
        .map_err(BeanError::Io)?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();

    if entries.len() == 1 && entries[0].is_dir() {
        Ok(entries.into_iter().next().expect("single entry"))
    } else {
        Ok(staging_dir.to_path_buf())
    }
}

/// Extrai um digest SHA-256 (64 caracteres hexadecimais) de texto bruto, `.sha256` ou `sha256sum.txt`.
pub fn extract_sha256_hex(input: &str) -> Option<String> {
    input
        .split(|c: char| !c.is_ascii_hexdigit())
        .find(|tok| tok.len() == 64 && tok.chars().all(|c| c.is_ascii_hexdigit()))
        .map(|tok| tok.to_ascii_lowercase())
}

/// Extrai o hash SHA-256 correspondente a um arquivo específico em um arquivo estilo `sha256sum.txt`.
pub fn extract_sha256_for_filename(input: &str, filename: &str) -> Option<String> {
    for line in input.lines() {
        if line.contains(filename)
            && let Some(hash) = extract_sha256_hex(line)
        {
            return Some(hash);
        }
    }
    extract_sha256_hex(input)
}

/// Calcula o SHA-256 de um array de bytes em hexadecimal minúsculo.
pub fn format_sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Detecta o shell do usuário para gerar comandos compatíveis em `env`.
pub fn detect_shell() -> ShellKind {
    if let Ok(shell_env) = std::env::var("SHELL") {
        let lower = shell_env.to_ascii_lowercase();
        if lower.ends_with("/fish") || lower == "fish" {
            return ShellKind::Fish;
        }
        if lower.ends_with("/zsh") || lower == "zsh" {
            return ShellKind::Zsh;
        }
        if lower.ends_with("/bash") || lower == "bash" {
            return ShellKind::Bash;
        }
        if lower.ends_with("/sh") || lower == "sh" {
            return ShellKind::Sh;
        }
    }

    if cfg!(windows) || std::env::var_os("PSModulePath").is_some() {
        return ShellKind::Powershell;
    }

    ShellKind::Bash
}

/// Formata comandos para adicionar uma lista de diretórios `bin/` ao início do `PATH` usando `std::env::join_paths`.
pub fn format_path_prepend(dirs: &[PathBuf], shell: ShellKind) -> Result<String, BeanError> {
    if dirs.is_empty() {
        return Ok(String::new());
    }

    match shell {
        ShellKind::Sh | ShellKind::Bash | ShellKind::Zsh => {
            let joined = std::env::join_paths(dirs)?;
            let joined_str = joined.to_string_lossy();
            let escaped = joined_str.replace('\\', "\\\\").replace('"', "\\\"");
            Ok(format!("export PATH=\"{escaped}:$PATH\"\n"))
        }
        ShellKind::Fish => {
            let quoted: Vec<String> = dirs
                .iter()
                .map(|p| {
                    let s = p.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
                    format!("\"{s}\"")
                })
                .collect();
            Ok(format!("set -gx PATH {} $PATH\n", quoted.join(" ")))
        }
        ShellKind::Powershell => {
            let joined = std::env::join_paths(dirs)?;
            let joined_str = joined.to_string_lossy();
            let escaped = joined_str.replace('"', "`\"");
            Ok(format!("$env:PATH = \"{escaped};$env:PATH\"\n"))
        }
    }
}

fn create_download_progress_bar(filename: &str, total_size: Option<u64>) -> ProgressBar {
    let pb = match total_size {
        Some(len) => {
            let bar = ProgressBar::new(len);
            bar.set_style(
                ProgressStyle::with_template(
                    "{spinner:.green} {msg}\n  [{elapsed_precise}] [{wide_bar:.cyan/blue}] {bytes}/{total_bytes} ({bytes_per_sec}, ETA {eta})",
                )
                .unwrap_or_else(|_| ProgressStyle::default_bar())
                .progress_chars("=> "),
            );
            bar
        }
        None => {
            let bar = ProgressBar::new_spinner();
            bar.set_style(
                ProgressStyle::with_template(
                    "{spinner:.green} {msg} [{elapsed_precise}] {bytes} ({bytes_per_sec})",
                )
                .unwrap_or_else(|_| ProgressStyle::default_spinner()),
            );
            bar.enable_steady_tick(Duration::from_millis(100));
            bar
        }
    };
    pb.set_message(format!("Baixando {filename}"));
    pb
}

fn unix_now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}
