pub mod provider;
pub mod spec;
pub mod storage;

use std::collections::{BTreeMap, BTreeSet};
use std::env::consts::{ARCH, OS};
use std::fs;
use std::path::{Path, PathBuf};

use crate::cli::{ShellKind, ToolsCommand};
use crate::config::{
    BeanPaths, GlobalConfig, find_project_toolchain_value, write_project_toolchain_value,
};
use crate::error::BeanError;
use crate::fs_util::{
    detect_shell, download_and_verify, extract_archive_atomically, format_path_prepend,
};
use crate::tools::provider::{build_tools_http_client, fetch_expected_sha256, provider_for};
use crate::tools::spec::{ToolKind, ToolSpec, compare_tool_versions};
use crate::tools::storage::{
    InstalledTool, clear_current_tool_version, finalize_clojure_install, get_current_tool_version,
    list_installed_tools, load_cached_tools_index, resolve_installed_tool,
    resolve_tool_binary_in_dir, save_cached_tools_index, set_current_tool_version,
};

/// Ponto de entrada para os subcomandos `bean tools ...`.
pub async fn run(command: ToolsCommand) -> Result<(), BeanError> {
    let paths = BeanPaths::resolve()?;
    let config = GlobalConfig::load(&paths.config_path())?;
    let cwd = std::env::current_dir().map_err(BeanError::Io)?;

    match command {
        ToolsCommand::List {
            tool,
            installed,
            refresh,
        } => {
            let filter = match tool {
                Some(t) => Some(t.parse::<ToolKind>()?),
                None => None,
            };
            handle_list(&paths, &config, &cwd, filter, installed, refresh).await
        }
        ToolsCommand::Install { spec } => {
            let item = handle_install(&paths, &spec).await?;
            println!(
                "Ferramenta instalada com sucesso: {} ({})",
                item.spec_string(),
                item.path.display()
            );
            Ok(())
        }
        ToolsCommand::Use { spec } => handle_use(&paths, &cwd, &spec).await,
        ToolsCommand::Default { spec } => handle_default(&paths, &spec),
        ToolsCommand::Remove { spec } => handle_remove(&paths, &spec),
        ToolsCommand::Env { shell } => handle_env(&paths, &cwd, shell),
    }
}

/// Interface pública para o futuro `bean build`:
/// resolve o caminho absoluto do binário correto para o SO atual (`kotlinc` vs `kotlinc.bat`, etc.),
/// respeitando a precedência `Bean.toml` > `~/.bean/tools/<tool>/current`.
#[allow(dead_code)]
pub fn resolve_tool_binary(
    tool: ToolKind,
    project_root: Option<&Path>,
) -> Result<PathBuf, BeanError> {
    let paths = BeanPaths::resolve()?;
    resolve_tool_binary_with_paths(&paths, tool, project_root, OS)
}

pub fn resolve_tool_binary_with_paths(
    paths: &BeanPaths,
    tool: ToolKind,
    project_root: Option<&Path>,
    target_os: &str,
) -> Result<PathBuf, BeanError> {
    let start_dir = match project_root {
        Some(p) => p.to_path_buf(),
        None => std::env::current_dir().map_err(BeanError::Io)?,
    };

    let installed = list_installed_tools(paths, Some(tool))?;
    let active = resolve_active_tool(paths, &start_dir, tool, &installed)?
        .ok_or_else(|| BeanError::ToolNotInstalled(tool.to_string()))?;

    resolve_tool_binary_in_dir(tool, &active.path, target_os)
}

/// Retorna a instalação ativa da ferramenta (respeitando `Bean.toml` > `~/.bean/tools/<tool>/current`).
pub fn resolve_active_tool_install(
    paths: &BeanPaths,
    tool: ToolKind,
    project_root: Option<&Path>,
) -> Result<Option<InstalledTool>, BeanError> {
    let start_dir = match project_root {
        Some(p) => p.to_path_buf(),
        None => std::env::current_dir().map_err(BeanError::Io)?,
    };
    let installed = list_installed_tools(paths, Some(tool))?;
    resolve_active_tool(paths, &start_dir, tool, &installed)
}

/// Retorna todos os diretórios `bin/` de ferramentas atualmente ativas para o projeto/ambiente.
pub fn collect_active_tool_bin_dirs(
    paths: &BeanPaths,
    project_root: &Path,
) -> Result<Vec<PathBuf>, BeanError> {
    let mut dirs = Vec::new();
    for tool in ToolKind::all() {
        let installed = list_installed_tools(paths, Some(tool))?;
        if let Some(active) = resolve_active_tool_best_effort(paths, project_root, tool, &installed)
        {
            dirs.push(active.bin_dir);
        }
    }
    Ok(dirs)
}

async fn handle_list(
    paths: &BeanPaths,
    config: &GlobalConfig,
    cwd: &Path,
    filter: Option<ToolKind>,
    installed_only: bool,
    refresh: bool,
) -> Result<(), BeanError> {
    let installed = list_installed_tools(paths, filter)?;
    let mut active_versions: BTreeMap<ToolKind, String> = BTreeMap::new();
    let check_kinds: Vec<ToolKind> = match filter {
        Some(t) => vec![t],
        None => ToolKind::all().to_vec(),
    };

    for tool in &check_kinds {
        if let Some(active) = resolve_active_tool_best_effort(paths, cwd, *tool, &installed) {
            active_versions.insert(*tool, active.version);
        }
    }

    if installed_only {
        if installed.is_empty() {
            println!(
                "Nenhuma ferramenta instalada encontrada em {}.",
                paths.tools_dir().display()
            );
            return Ok(());
        }

        let mut rows = Vec::new();
        for item in &installed {
            let status = if active_versions.get(&item.tool) == Some(&item.version) {
                ">>>"
            } else {
                "*"
            };
            rows.push(ToolListRow {
                tool: item.tool.to_string(),
                version: item.version.clone(),
                status: status.to_string(),
            });
        }
        print_tools_table(&rows);
        return Ok(());
    }

    let index = fetch_or_load_tools_index(paths, config, filter, refresh).await?;

    let mut rows = Vec::new();
    match filter {
        Some(tool) => {
            let installed_set: BTreeSet<String> = installed
                .iter()
                .filter(|i| i.tool == tool)
                .map(|i| i.version.clone())
                .collect();
            let mut all_versions: Vec<String> = index
                .get(tool.as_str())
                .cloned()
                .unwrap_or_default();
            for inst in &installed_set {
                if !all_versions.contains(inst) {
                    all_versions.push(inst.clone());
                }
            }
            all_versions.sort_by(|a, b| compare_tool_versions(b, a));

            for ver in all_versions {
                let status = if active_versions.get(&tool) == Some(&ver) {
                    ">>>"
                } else if installed_set.contains(&ver) {
                    "*"
                } else {
                    ""
                };
                rows.push(ToolListRow {
                    tool: tool.to_string(),
                    version: ver,
                    status: status.to_string(),
                });
            }
        }
        None => {
            for tool in ToolKind::all() {
                let remote_versions = index.get(tool.as_str()).cloned().unwrap_or_default();
                let latest = remote_versions.first().cloned();
                let tool_installed: Vec<&InstalledTool> =
                    installed.iter().filter(|i| i.tool == tool).collect();

                let mut shown_versions = BTreeSet::new();
                for item in &tool_installed {
                    shown_versions.insert(item.version.clone());
                    let status = if active_versions.get(&tool) == Some(&item.version) {
                        ">>>"
                    } else {
                        "*"
                    };
                    rows.push(ToolListRow {
                        tool: tool.to_string(),
                        version: item.version.clone(),
                        status: status.to_string(),
                    });
                }

                if let Some(latest_ver) = latest
                    && !shown_versions.contains(&latest_ver)
                {
                    rows.push(ToolListRow {
                        tool: tool.to_string(),
                        version: format!("{latest_ver} (latest)"),
                        status: String::new(),
                    });
                }
            }
        }
    }

    if rows.is_empty() {
        println!("Nenhuma versão encontrada.");
        return Ok(());
    }

    print_tools_table(&rows);
    Ok(())
}

async fn handle_install(paths: &BeanPaths, raw_spec: &str) -> Result<InstalledTool, BeanError> {
    paths.ensure_layout()?;
    let spec = ToolSpec::parse(raw_spec)?;
    let client = build_tools_http_client()?;
    let provider = provider_for(spec.tool);

    let asset = provider
        .resolve_asset(&client, OS, ARCH, spec.version.as_deref())
        .await?;

    let final_dir = paths.tool_dir(spec.tool.as_str()).join(&asset.version);
    if final_dir.exists() && final_dir.join("bin").is_dir() {
        let installed = list_installed_tools(paths, Some(spec.tool))?;
        if let Some(existing) = installed.into_iter().find(|i| i.version == asset.version) {
            eprintln!(
                "Ferramenta {} já está instalada em {}.",
                existing.spec_string(),
                existing.path.display()
            );
            return Ok(existing);
        }
    }

    eprintln!(
        "Resolvido: {}@{} ({}) [{}/{}]",
        spec.tool, asset.version, asset.filename, OS, ARCH
    );

    let expected_sha256 = fetch_expected_sha256(&client, &asset).await?;
    if expected_sha256.is_none() {
        eprintln!(
            "Aviso: nenhum arquivo .sha256 disponível para {}; prosseguindo sem verificação de hash.",
            asset.filename
        );
    }

    let archive_path = download_and_verify(
        &client,
        &asset.download_url,
        &asset.archive_cache_name,
        &paths.archives_dir(),
        expected_sha256.as_deref(),
        None,
    )
    .await?;

    eprintln!("Instalando em {}...", final_dir.display());
    if asset.is_uberjar_fallback {
        let staging_dir = paths
            .staging_dir()
            .join(format!(".clojure-jar-{}", std::process::id()));
        tokio::fs::create_dir_all(&staging_dir)
            .await
            .map_err(BeanError::Io)?;
        let staged_jar = staging_dir.join(&asset.filename);
        tokio::fs::copy(&archive_path, &staged_jar)
            .await
            .map_err(BeanError::Io)?;
        let _ = fs::remove_file(&archive_path);
        finalize_clojure_install(&staging_dir, &asset.version, true)?;
        if let Some(parent) = final_dir.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(BeanError::Io)?;
        }
        tokio::fs::rename(&staging_dir, &final_dir)
            .await
            .map_err(BeanError::Io)?;
    } else {
        let extract_res =
            extract_archive_atomically(&archive_path, &paths.staging_dir(), &final_dir, true).await;
        let _ = fs::remove_file(&archive_path);
        extract_res?;

        if spec.tool == ToolKind::Clojure {
            finalize_clojure_install(&final_dir, &asset.version, false)?;
        }
    }

    // Valida que o executável esperado está acessível após a instalação.
    let _ = resolve_tool_binary_in_dir(spec.tool, &final_dir, OS)?;

    let installed = list_installed_tools(paths, Some(spec.tool))?;
    let item = installed
        .iter()
        .find(|i| i.version == asset.version)
        .cloned()
        .ok_or_else(|| {
            BeanError::InvalidArchive(format!(
                "Instalação incompleta em {}",
                final_dir.display()
            ))
        })?;

    if installed.len() == 1 && get_current_tool_version(paths, spec.tool)?.is_none() {
        set_current_tool_version(paths, spec.tool, &item.path)?;
        eprintln!(
            "Definida como versão padrão global em {} -> {}",
            paths.tool_current_link(spec.tool.as_str()).display(),
            item.path.display()
        );
    }

    Ok(item)
}

async fn handle_use(paths: &BeanPaths, cwd: &Path, raw_spec: &str) -> Result<(), BeanError> {
    let spec = ToolSpec::parse(raw_spec)?;
    let installed = list_installed_tools(paths, Some(spec.tool))?;

    let item = match resolve_installed_tool(&installed, spec.tool, spec.version.as_deref(), true) {
        Ok(found) => found,
        Err(BeanError::ToolNotInstalled(_)) => {
            eprintln!(
                "Ferramenta '{}' não instalada localmente; iniciando instalação...",
                spec
            );
            handle_install(paths, raw_spec).await?
        }
        Err(err) => return Err(err),
    };

    let manifest_path = write_project_toolchain_value(cwd, spec.tool.as_str(), &item.version)?;
    println!(
        "Projeto configurado em {} para usar {} = \"{}\".",
        manifest_path.display(),
        spec.tool,
        item.version
    );
    Ok(())
}

fn handle_default(paths: &BeanPaths, raw_spec: &str) -> Result<(), BeanError> {
    let spec = ToolSpec::parse(raw_spec)?;
    let installed = list_installed_tools(paths, Some(spec.tool))?;
    let item = resolve_installed_tool(&installed, spec.tool, spec.version.as_deref(), true)?;

    set_current_tool_version(paths, spec.tool, &item.path)?;
    println!(
        "Versão padrão global de {} atualizada: {} -> {}",
        spec.tool,
        paths.tool_current_link(spec.tool.as_str()).display(),
        item.path.display()
    );
    Ok(())
}

fn handle_remove(paths: &BeanPaths, raw_spec: &str) -> Result<(), BeanError> {
    let spec = ToolSpec::parse(raw_spec)?;
    let installed = list_installed_tools(paths, Some(spec.tool))?;
    let target = resolve_installed_tool(&installed, spec.tool, spec.version.as_deref(), false)?;

    let was_current = get_current_tool_version(paths, spec.tool)?
        .is_some_and(|cur| cur.version == target.version);

    // No Windows, remover a NTFS junction antes da pasta alvo evita erro de exclusão.
    if was_current {
        clear_current_tool_version(paths, spec.tool)?;
    }

    fs::remove_dir_all(&target.path).map_err(BeanError::Io)?;
    println!(
        "Ferramenta removida: {} ({})",
        target.spec_string(),
        target.path.display()
    );

    if was_current {
        let remaining = list_installed_tools(paths, Some(spec.tool))?;
        if let Some(next_default) = remaining.first() {
            set_current_tool_version(paths, spec.tool, &next_default.path)?;
            eprintln!(
                "Aviso: a versão padrão anterior de {} foi removida. current agora aponta para {}.",
                spec.tool, next_default.version
            );
        } else {
            eprintln!(
                "Aviso: a versão padrão anterior de {} foi removida e não há outras versões instaladas; o link current foi limpo.",
                spec.tool
            );
        }
    }

    Ok(())
}

fn handle_env(
    paths: &BeanPaths,
    cwd: &Path,
    shell_override: Option<ShellKind>,
) -> Result<(), BeanError> {
    let installed = list_installed_tools(paths, None)?;
    let mut bin_dirs = Vec::new();

    for tool in ToolKind::all() {
        if let Some(active) = resolve_active_tool(paths, cwd, tool, &installed)? {
            bin_dirs.push(active.bin_dir);
        }
    }

    if bin_dirs.is_empty() {
        return Err(BeanError::NoActiveTool);
    }

    let shell = shell_override.unwrap_or_else(detect_shell);
    let output = format_path_prepend(&bin_dirs, shell)?;
    print!("{output}");
    Ok(())
}

async fn fetch_or_load_tools_index(
    paths: &BeanPaths,
    config: &GlobalConfig,
    filter: Option<ToolKind>,
    refresh: bool,
) -> Result<BTreeMap<String, Vec<String>>, BeanError> {
    let mut index = if !refresh {
        load_cached_tools_index(paths, config.cache_ttl_hours).unwrap_or_default()
    } else {
        BTreeMap::new()
    };

    let needed: Vec<ToolKind> = match filter {
        Some(t) => vec![t],
        None => ToolKind::all().to_vec(),
    };

    let missing: Vec<ToolKind> = needed
        .into_iter()
        .filter(|t| refresh || !index.contains_key(t.as_str()))
        .collect();

    if !missing.is_empty() {
        let client = build_tools_http_client()?;
        for tool in missing {
            let provider = provider_for(tool);
            let versions = provider.list_versions(&client).await?;
            index.insert(provider.kind().as_str().to_string(), versions);
        }
        save_cached_tools_index(paths, &index)?;
    }

    Ok(index)
}

fn resolve_active_tool(
    paths: &BeanPaths,
    cwd: &Path,
    tool: ToolKind,
    installed: &[InstalledTool],
) -> Result<Option<InstalledTool>, BeanError> {
    if let Some((manifest, ver)) = find_project_toolchain_value(cwd, tool.as_str())? {
        return resolve_installed_tool(installed, tool, Some(&ver), true)
            .map(Some)
            .map_err(|err| match err {
                BeanError::ToolNotInstalled(_) => BeanError::ProjectToolNotInstalled {
                    manifest,
                    tool: tool.to_string(),
                    version: ver,
                },
                other => other,
            });
    }

    get_current_tool_version(paths, tool)
}

fn resolve_active_tool_best_effort(
    paths: &BeanPaths,
    cwd: &Path,
    tool: ToolKind,
    installed: &[InstalledTool],
) -> Option<InstalledTool> {
    match resolve_active_tool(paths, cwd, tool, installed) {
        Ok(found) => found,
        Err(err) => {
            eprintln!("Aviso: {err}");
            None
        }
    }
}

struct ToolListRow {
    tool: String,
    version: String,
    status: String,
}

fn print_tools_table(rows: &[ToolListRow]) {
    let tool_w = rows
        .iter()
        .map(|r| r.tool.len())
        .max()
        .unwrap_or(10)
        .max("Ferramenta".len());
    let ver_w = rows
        .iter()
        .map(|r| r.version.len())
        .max()
        .unwrap_or(8)
        .max("Versão".len());
    let status_w = "Status".len().max(3);

    println!(
        "{:<tool_w$} | {:<ver_w$} | {:<status_w$}",
        "Ferramenta", "Versão", "Status"
    );
    println!(
        "{:-<tool_w$}-+-{:-<ver_w$}-+-{:-<status_w$}",
        "", "", ""
    );

    let mut prev_tool: Option<&str> = None;
    for row in rows {
        if let Some(prev) = prev_tool
            && prev != row.tool
        {
            println!(
                "{:-<tool_w$}-+-{:-<ver_w$}-+-{:-<status_w$}",
                "", "", ""
            );
        }
        println!(
            "{:<tool_w$} | {:<ver_w$} | {:<status_w$}",
            row.tool, row.version, row.status
        );
        prev_tool = Some(&row.tool);
    }

    println!("\nLegenda: >>> = ativa | * = instalada localmente");
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn resolves_tool_binary_respecting_bean_toml_over_current() {
        let tmp = tempdir().unwrap();
        let paths = BeanPaths::from_root(tmp.path().join(".bean"));
        paths.ensure_layout().unwrap();

        let v1 = paths.tool_dir("kotlin").join("2.0.10");
        let v2 = paths.tool_dir("kotlin").join("2.0.20");
        let bin_name = ToolKind::Kotlin.binary_candidates(OS)[0].clone();

        fs::create_dir_all(v1.join("bin")).unwrap();
        fs::write(v1.join("bin").join(&bin_name), b"").unwrap();
        fs::create_dir_all(v2.join("bin")).unwrap();
        fs::write(v2.join("bin").join(&bin_name), b"").unwrap();

        set_current_tool_version(&paths, ToolKind::Kotlin, &v1).unwrap();

        let proj = tmp.path().join("my-app");
        fs::create_dir_all(&proj).unwrap();

        // Sem Bean.toml -> usa current (2.0.10)
        let resolved_global =
            resolve_tool_binary_with_paths(&paths, ToolKind::Kotlin, Some(&proj), OS).unwrap();
        assert_eq!(resolved_global, v1.join("bin").join(&bin_name));

        // Com Bean.toml -> prioriza 2.0.20
        write_project_toolchain_value(&proj, "kotlin", "2.0.20").unwrap();
        let resolved_proj =
            resolve_tool_binary_with_paths(&paths, ToolKind::Kotlin, Some(&proj), OS).unwrap();
        assert_eq!(resolved_proj, v2.join("bin").join(&bin_name));
    }

    #[test]
    fn format_path_prepend_joins_multiple_tools() {
        let dirs = vec![
            PathBuf::from("/home/u/.bean/tools/kotlin/2.0.20/bin"),
            PathBuf::from("/home/u/.bean/tools/scala/3.5.2/bin"),
        ];

        let bash = format_path_prepend(&dirs, ShellKind::Bash).unwrap();
        assert!(bash.starts_with("export PATH=\""));
        assert!(bash.contains("kotlin/2.0.20/bin"));
        assert!(bash.contains("scala/3.5.2/bin"));

        let fish = format_path_prepend(&dirs, ShellKind::Fish).unwrap();
        assert!(fish.starts_with("set -gx PATH "));
        assert!(fish.ends_with("$PATH\n"));

        let ps = format_path_prepend(&dirs, ShellKind::Powershell).unwrap();
        assert!(ps.starts_with("$env:PATH = \""));
    }
}
