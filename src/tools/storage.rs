use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::BeanPaths;
use crate::error::BeanError;
use crate::fs_util::{
    create_dir_link, ensure_unix_bin_permissions, link_exists, remove_dir_link, unix_now_secs,
};
use crate::tools::spec::{ToolKind, compare_tool_versions};

/// Cache serializado em `~/.bean/cache/tools-index.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedToolsIndex {
    pub fetched_at_unix: u64,
    pub tools: BTreeMap<String, Vec<String>>,
}

/// Representação de uma versão instalada de uma ferramenta em `~/.bean/tools/<tool>/<version>/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledTool {
    pub tool: ToolKind,
    pub version: String,
    pub path: PathBuf,
    pub bin_dir: PathBuf,
}

impl InstalledTool {
    pub fn spec_string(&self) -> String {
        format!("{}@{}", self.tool, self.version)
    }
}

/// Carrega o índice remoto em cache se dentro do TTL.
pub fn load_cached_tools_index(
    paths: &BeanPaths,
    ttl_hours: u64,
) -> Option<BTreeMap<String, Vec<String>>> {
    let content = fs::read_to_string(paths.tools_index_cache_path()).ok()?;
    let cached: CachedToolsIndex = serde_json::from_str(&content).ok()?;

    let now = unix_now_secs();
    let max_age = ttl_hours.saturating_mul(3600);
    if now.saturating_sub(cached.fetched_at_unix) >= max_age {
        return None;
    }

    Some(cached.tools)
}

/// Salva o índice remoto de ferramentas em `~/.bean/cache/tools-index.json` de forma atômica.
pub fn save_cached_tools_index(
    paths: &BeanPaths,
    tools: &BTreeMap<String, Vec<String>>,
) -> Result<(), BeanError> {
    paths.ensure_layout()?;
    let payload = CachedToolsIndex {
        fetched_at_unix: unix_now_secs(),
        tools: tools.clone(),
    };
    let json = serde_json::to_string_pretty(&payload).map_err(|source| BeanError::Json {
        context: "serializando cache de ferramentas".to_string(),
        source,
    })?;

    let target = paths.tools_index_cache_path();
    let tmp = paths
        .cache_dir()
        .join(format!(".tools-index.tmp.{}", std::process::id()));
    fs::write(&tmp, json).map_err(BeanError::Io)?;
    fs::rename(&tmp, &target).map_err(BeanError::Io)?;
    Ok(())
}

/// Lista versões instaladas para todas as ferramentas (ou para uma ferramenta específica).
pub fn list_installed_tools(
    paths: &BeanPaths,
    filter: Option<ToolKind>,
) -> Result<Vec<InstalledTool>, BeanError> {
    let kinds: Vec<ToolKind> = match filter {
        Some(t) => vec![t],
        None => ToolKind::all().to_vec(),
    };

    let mut installed = Vec::new();
    for tool in kinds {
        let tool_root = paths.tool_dir(tool.as_str());
        if !tool_root.is_dir() {
            continue;
        }
        for entry in fs::read_dir(&tool_root).map_err(BeanError::Io)? {
            let entry = entry.map_err(BeanError::Io)?;
            let name = entry.file_name().to_string_lossy().to_string();
            if name == "current" || name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let bin_dir = path.join("bin");
            if !bin_dir.is_dir() {
                continue;
            }
            installed.push(InstalledTool {
                tool,
                version: name,
                path,
                bin_dir,
            });
        }
    }

    installed.sort_by(|a, b| {
        a.tool
            .cmp(&b.tool)
            .then_with(|| compare_tool_versions(&b.version, &a.version))
    });

    Ok(installed)
}

/// Resolve uma versão instalada para `<tool>` ou `<tool>@<version>`.
pub fn resolve_installed_tool(
    installed: &[InstalledTool],
    tool: ToolKind,
    requested_version: Option<&str>,
    prefer_newest: bool,
) -> Result<InstalledTool, BeanError> {
    let mut matches: Vec<InstalledTool> = installed
        .iter()
        .filter(|item| item.tool == tool)
        .filter(|item| match requested_version {
            Some(v) => item.version == v,
            None => true,
        })
        .cloned()
        .collect();

    if matches.is_empty() {
        let spec_str = match requested_version {
            Some(v) => format!("{tool}@{v}"),
            None => tool.to_string(),
        };
        return Err(BeanError::ToolNotInstalled(spec_str));
    }

    if matches.len() == 1 {
        return Ok(matches.remove(0));
    }

    if prefer_newest && requested_version.is_none() {
        matches.sort_by(|a, b| compare_tool_versions(&b.version, &a.version));
        return Ok(matches.remove(0));
    }

    let candidates = matches
        .iter()
        .map(InstalledTool::spec_string)
        .collect::<Vec<_>>()
        .join(", ");
    Err(BeanError::AmbiguousInstalledTool {
        tool: tool.to_string(),
        spec: requested_version.unwrap_or("latest").to_string(),
        candidates,
    })
}

/// Retorna a versão atualmente apontada por `~/.bean/tools/<tool>/current`.
pub fn get_current_tool_version(
    paths: &BeanPaths,
    tool: ToolKind,
) -> Result<Option<InstalledTool>, BeanError> {
    let link = paths.tool_current_link(tool.as_str());
    if !link_exists(&link) {
        return Ok(None);
    }

    let Ok(resolved) = fs::canonicalize(&link) else {
        return Ok(None);
    };

    let installed = list_installed_tools(paths, Some(tool))?;
    for item in installed {
        if let Ok(canon) = fs::canonicalize(&item.path)
            && canon == resolved
        {
            return Ok(Some(item));
        }
    }

    Ok(None)
}

/// Atualiza `~/.bean/tools/<tool>/current` via symlink (Unix) ou NTFS Junction (Windows).
pub fn set_current_tool_version(
    paths: &BeanPaths,
    tool: ToolKind,
    target_dir: &Path,
) -> Result<(), BeanError> {
    paths.ensure_layout()?;
    create_dir_link(target_dir, &paths.tool_current_link(tool.as_str()))
}

/// Remove o symlink/junction `~/.bean/tools/<tool>/current` se existir.
pub fn clear_current_tool_version(paths: &BeanPaths, tool: ToolKind) -> Result<(), BeanError> {
    remove_dir_link(&paths.tool_current_link(tool.as_str()))
}

/// Resolve o executável principal da ferramenta dentro de `install_dir/bin/` conforme o SO.
pub fn resolve_tool_binary_in_dir(
    tool: ToolKind,
    install_dir: &Path,
    target_os: &str,
) -> Result<PathBuf, BeanError> {
    let bin_dir = install_dir.join("bin");
    for candidate in tool.binary_candidates(target_os) {
        let full = bin_dir.join(&candidate);
        if full.is_file() {
            return Ok(full);
        }
    }

    Err(BeanError::ToolBinaryNotFound {
        tool: tool.to_string(),
        binary: tool.binary_candidates(target_os)[0].clone(),
        path: bin_dir,
    })
}

/// Ajusta o layout extraído da Clojure CLI (Unix `install.sh`, Windows `ClojureTools.psm1` ou uberjar)
/// para que `~/.bean/tools/clojure/<ver>/bin/` exponha `clojure` / `clojure.bat` de forma uniforme.
pub fn finalize_clojure_install(
    install_dir: &Path,
    version: &str,
    is_uberjar_fallback: bool,
) -> Result<(), BeanError> {
    let bin_dir = install_dir.join("bin");
    fs::create_dir_all(&bin_dir).map_err(BeanError::Io)?;

    if is_uberjar_fallback {
        let libexec = install_dir.join("libexec");
        fs::create_dir_all(&libexec).map_err(BeanError::Io)?;
        let jar_name = format!("clojure-tools-{version}.jar");
        let src_jar = install_dir.join(&jar_name);
        let dest_jar = libexec.join(&jar_name);
        if src_jar.exists() && !dest_jar.exists() {
            fs::rename(&src_jar, &dest_jar).map_err(BeanError::Io)?;
        }
        write_clojure_jar_bat(&bin_dir, &jar_name)?;
        return Ok(());
    }

    // Layout Windows oficial (`ClojureTools.psm1` no pacote `.zip`).
    if install_dir.join("ClojureTools.psm1").is_file() {
        write_clojure_ps_bat(&bin_dir)?;
        return Ok(());
    }

    // Layout Unix oficial (`clojure-tools-{ver}.tar.gz`).
    let libexec = install_dir.join("libexec");
    fs::create_dir_all(&libexec).map_err(BeanError::Io)?;
    for entry in fs::read_dir(install_dir).map_err(BeanError::Io)? {
        let entry = entry.map_err(BeanError::Io)?;
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("jar") {
            let dest = libexec.join(entry.file_name());
            fs::rename(&path, &dest).map_err(BeanError::Io)?;
        }
    }

    let prefix_str = install_dir.to_string_lossy();
    let clojure_src = install_dir.join("clojure");
    if clojure_src.is_file() {
        let content = fs::read_to_string(&clojure_src).map_err(BeanError::Io)?;
        let patched = content.replace("PREFIX", &prefix_str);
        let clojure_bin = bin_dir.join("clojure");
        fs::write(&clojure_bin, patched).map_err(BeanError::Io)?;
        let _ = fs::remove_file(&clojure_src);
    }

    let clj_src = install_dir.join("clj");
    if clj_src.is_file() {
        let content = fs::read_to_string(&clj_src).map_err(BeanError::Io)?;
        let bin_str = bin_dir.to_string_lossy();
        let patched = content.replace("BINDIR", &bin_str);
        let clj_bin = bin_dir.join("clj");
        fs::write(&clj_bin, patched).map_err(BeanError::Io)?;
        let _ = fs::remove_file(&clj_src);
    }

    ensure_unix_bin_permissions(install_dir)?;
    Ok(())
}

fn write_clojure_ps_bat(bin_dir: &Path) -> Result<(), BeanError> {
    let script = "@echo off\r\nsetlocal\r\npowershell -NoProfile -ExecutionPolicy Bypass -Command \"Import-Module '%~dp0..\\ClojureTools.psm1'; Invoke-Clojure %*\"\r\n";
    fs::write(bin_dir.join("clojure.bat"), script).map_err(BeanError::Io)?;
    fs::write(bin_dir.join("clj.bat"), script).map_err(BeanError::Io)?;
    Ok(())
}

fn write_clojure_jar_bat(bin_dir: &Path, jar_name: &str) -> Result<(), BeanError> {
    let script = format!(
        "@echo off\r\nsetlocal\r\nif defined JAVA_HOME (\r\n  \"%JAVA_HOME%\\bin\\java.exe\" -jar \"%~dp0..\\libexec\\{jar_name}\" %*\r\n) else (\r\n  java -jar \"%~dp0..\\libexec\\{jar_name}\" %*\r\n)\r\n"
    );
    fs::write(bin_dir.join("clojure.bat"), &script).map_err(BeanError::Io)?;
    fs::write(bin_dir.join("clj.bat"), &script).map_err(BeanError::Io)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_util::extract_archive_atomically;
    use std::fs::File;
    use std::io;
    use tempfile::tempdir;
    use zip::write::SimpleFileOptions;

    #[tokio::test]
    async fn zip_extraction_forces_unix_exec_permissions_on_bin() {
        let tmp = tempdir().unwrap();
        let paths = BeanPaths::from_root(tmp.path().join(".bean"));
        paths.ensure_layout().unwrap();

        let archive_path = paths.archives_dir().join("kotlin-compiler-2.0.20.zip");
        {
            let file = File::create(&archive_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            // Propositalmente sem permissão executável no metadata do zip.
            let options = SimpleFileOptions::default().unix_permissions(0o644);
            zip.start_file("kotlinc/bin/kotlinc", options).unwrap();
            io::Write::write_all(&mut zip, b"#!/bin/sh\necho kotlinc\n").unwrap();
            zip.start_file("kotlinc/bin/kotlinc.bat", options).unwrap();
            io::Write::write_all(&mut zip, b"@echo off\r\n").unwrap();
            zip.finish().unwrap();
        }

        let final_dest = paths.tool_dir("kotlin").join("2.0.20");
        let extracted = extract_archive_atomically(
            &archive_path,
            &paths.staging_dir(),
            &final_dest,
            true,
        )
        .await
        .unwrap();

        assert_eq!(extracted, final_dest);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(final_dest.join("bin").join("kotlinc"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
        }

        let bin = resolve_tool_binary_in_dir(ToolKind::Kotlin, &final_dest, std::env::consts::OS)
            .unwrap();
        assert!(bin.exists());
    }

    #[test]
    fn finalizes_clojure_unix_and_windows_layouts() {
        let tmp = tempdir().unwrap();

        // Caso Unix
        let unix_dir = tmp.path().join("clj-unix");
        fs::create_dir_all(&unix_dir).unwrap();
        fs::write(unix_dir.join("clojure-tools-1.12.8.jar"), b"jar").unwrap();
        fs::write(
            unix_dir.join("clojure"),
            b"#!/usr/bin/env bash\ninstall_dir=PREFIX\n",
        )
        .unwrap();
        fs::write(unix_dir.join("clj"), b"#!/usr/bin/env bash\nBINDIR/clojure\n").unwrap();

        finalize_clojure_install(&unix_dir, "1.12.8", false).unwrap();
        assert!(unix_dir.join("libexec").join("clojure-tools-1.12.8.jar").is_file());
        let clojure_script = fs::read_to_string(unix_dir.join("bin").join("clojure")).unwrap();
        assert!(!clojure_script.contains("PREFIX"));
        assert!(clojure_script.contains(&unix_dir.to_string_lossy().to_string()));
        assert!(resolve_tool_binary_in_dir(ToolKind::Clojure, &unix_dir, "linux").is_ok());

        // Caso Windows uberjar fallback
        let win_dir = tmp.path().join("clj-win");
        fs::create_dir_all(&win_dir).unwrap();
        fs::write(win_dir.join("clojure-tools-1.12.8.jar"), b"jar").unwrap();
        finalize_clojure_install(&win_dir, "1.12.8", true).unwrap();
        let bat = resolve_tool_binary_in_dir(ToolKind::Clojure, &win_dir, "windows").unwrap();
        assert_eq!(bat.file_name().unwrap(), "clojure.bat");
    }

    #[test]
    fn manages_tool_current_link() {
        let tmp = tempdir().unwrap();
        let paths = BeanPaths::from_root(tmp.path().join(".bean"));
        paths.ensure_layout().unwrap();

        let ver_dir = paths.tool_dir("kotlin").join("2.0.20");
        fs::create_dir_all(ver_dir.join("bin")).unwrap();
        fs::write(ver_dir.join("bin").join("kotlinc"), b"").unwrap();

        set_current_tool_version(&paths, ToolKind::Kotlin, &ver_dir).unwrap();
        let cur = get_current_tool_version(&paths, ToolKind::Kotlin)
            .unwrap()
            .unwrap();
        assert_eq!(cur.version, "2.0.20");

        clear_current_tool_version(&paths, ToolKind::Kotlin).unwrap();
        assert!(
            get_current_tool_version(&paths, ToolKind::Kotlin)
                .unwrap()
                .is_none()
        );
    }
}
