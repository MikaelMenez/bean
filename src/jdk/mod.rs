pub mod foojay;
pub mod spec;
pub mod storage;

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::Path;

use crate::cli::{JdkCommand, ShellKind};
use crate::config::{
    BeanPaths, GlobalConfig, find_project_toolchain_value, write_project_toolchain_value,
};
use crate::error::BeanError;
use crate::fs_util::{
    detect_shell, download_and_verify, extract_archive_atomically, format_path_prepend,
};
use crate::jdk::foojay::{FoojayClient, JdkPackage};
use crate::jdk::spec::{JdkSpec, compare_versions};
use crate::jdk::storage::{
    InstalledJdk, clear_current_global_jdk, get_current_global_jdk, list_installed_jdks,
    load_cached_catalog, resolve_installed_jdk, save_cached_catalog, set_current_global_jdk,
};
use crate::platform::{Platform, detect_platform};

/// Ponto de entrada para os subcomandos `bean jdk ...`.
pub async fn run(command: JdkCommand) -> Result<(), BeanError> {
    let paths = BeanPaths::resolve()?;
    let config = GlobalConfig::load(&paths.config_path())?;
    let cwd = std::env::current_dir().map_err(BeanError::Io)?;

    match command {
        JdkCommand::List {
            distro,
            installed,
            refresh,
        } => handle_list(&paths, &config, &cwd, distro.as_deref(), installed, refresh).await,
        JdkCommand::Install { spec, javafx } => {
            let jdk = handle_install(&paths, &config, &spec, javafx).await?;
            println!(
                "JDK instalada com sucesso: {} ({})",
                jdk.spec_string(),
                jdk.path.display()
            );
            Ok(())
        }
        JdkCommand::Use { spec } => handle_use(&paths, &config, &cwd, &spec).await,
        JdkCommand::Default { spec } => handle_default(&paths, &config, &spec),
        JdkCommand::Remove { spec } => handle_remove(&paths, &config, &spec),
        JdkCommand::Env { shell } => handle_env(&paths, &config, &cwd, shell),
    }
}

/// Resolve o `JAVA_HOME` ativo (priorizando `Bean.toml` local sobre `~/.bean/current`).
#[allow(dead_code)]
pub fn resolve_active_java_home(
    paths: &BeanPaths,
    config: &GlobalConfig,
    cwd: &Path,
) -> Result<Option<std::path::PathBuf>, BeanError> {
    let installed = list_installed_jdks(paths)?;
    match resolve_active_jdk(paths, config, cwd, &installed) {
        Ok(jdk) => Ok(Some(jdk.java_home)),
        Err(BeanError::NoActiveJdk) => Ok(None),
        Err(err) => Err(err),
    }
}

async fn handle_list(
    paths: &BeanPaths,
    config: &GlobalConfig,
    cwd: &Path,
    distro_filter: Option<&str>,
    installed_only: bool,
    refresh: bool,
) -> Result<(), BeanError> {
    let installed = list_installed_jdks(paths)?;
    let active = resolve_active_jdk_best_effort(paths, config, cwd, &installed);

    if installed_only {
        let filtered: Vec<&InstalledJdk> = installed
            .iter()
            .filter(|jdk| {
                distro_filter
                    .map(|d| jdk.distribution.eq_ignore_ascii_case(d))
                    .unwrap_or(true)
            })
            .collect();

        if filtered.is_empty() {
            println!(
                "Nenhuma JDK instalada encontrada em {}.",
                paths.jdks_dir().display()
            );
            return Ok(());
        }

        let mut rows = Vec::new();
        for jdk in filtered {
            let status = if active.as_ref().is_some_and(|a| a.dir_name == jdk.dir_name) {
                ">>>"
            } else {
                "*"
            };
            rows.push(ListRow {
                distribution: jdk.distribution.clone(),
                java_version: jdk.version.clone(),
                support: "-".to_string(),
                status: status.to_string(),
            });
        }
        print_jdk_table(&rows);
        return Ok(());
    }

    let platform = detect_platform()?;
    let packages = fetch_or_load_catalog(paths, config, &platform, refresh).await?;

    let installed_map: HashMap<(String, String), &InstalledJdk> = installed
        .iter()
        .map(|jdk| {
            (
                (jdk.distribution.to_ascii_lowercase(), jdk.version.clone()),
                jdk,
            )
        })
        .collect();

    let mut unique: BTreeMap<(String, String), JdkPackage> = BTreeMap::new();
    for pkg in packages {
        if let Some(filter) = distro_filter
            && !pkg.distribution.eq_ignore_ascii_case(filter)
        {
            continue;
        }
        let key = (
            pkg.distribution.to_ascii_lowercase(),
            pkg.clean_java_version().to_string(),
        );
        match unique.get(&key) {
            Some(existing) if !existing.javafx_bundled && pkg.javafx_bundled => {}
            Some(existing) if existing.feature.is_empty() && !pkg.feature.is_empty() => {}
            _ => {
                unique.insert(key, pkg);
            }
        }
    }

    let mut rows: Vec<ListRow> = Vec::new();
    let mut seen_installed: HashMap<(String, String), bool> = HashMap::new();

    for ((distro, clean_ver), pkg) in unique {
        let status = match installed_map.get(&(distro.clone(), clean_ver.clone())) {
            Some(jdk) => {
                seen_installed.insert((distro.clone(), clean_ver.clone()), true);
                if active.as_ref().is_some_and(|a| a.dir_name == jdk.dir_name) {
                    ">>>"
                } else {
                    "*"
                }
            }
            None => "",
        };

        let support = pkg
            .term_of_support
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_uppercase())
            .unwrap_or_else(|| "-".to_string());

        rows.push(ListRow {
            distribution: pkg.distribution,
            java_version: clean_ver,
            support,
            status: status.to_string(),
        });
    }

    for jdk in &installed {
        if let Some(filter) = distro_filter
            && !jdk.distribution.eq_ignore_ascii_case(filter)
        {
            continue;
        }
        let key = (jdk.distribution.to_ascii_lowercase(), jdk.version.clone());
        if !seen_installed.contains_key(&key) {
            let status = if active.as_ref().is_some_and(|a| a.dir_name == jdk.dir_name) {
                ">>>"
            } else {
                "*"
            };
            rows.push(ListRow {
                distribution: jdk.distribution.clone(),
                java_version: jdk.version.clone(),
                support: "-".to_string(),
                status: status.to_string(),
            });
        }
    }

    if rows.is_empty() {
        let suffix = distro_filter
            .map(|d| format!(" para a distribuição '{d}'"))
            .unwrap_or_default();
        println!("Nenhuma JDK encontrada{suffix} em {platform}.");
        return Ok(());
    }

    print_jdk_table(&rows);
    Ok(())
}

async fn handle_install(
    paths: &BeanPaths,
    config: &GlobalConfig,
    raw_spec: &str,
    javafx: bool,
) -> Result<InstalledJdk, BeanError> {
    paths.ensure_layout()?;
    let spec = JdkSpec::parse(raw_spec)?;
    let platform = detect_platform()?;
    let client = FoojayClient::new()?;

    let pkg = client
        .resolve_package(&spec, &config.default_distribution, javafx, &platform)
        .await?;

    let clean_ver = pkg.clean_java_version().to_string();
    let dir_name = format!("{}-{clean_ver}", pkg.distribution);
    let final_dir = paths.jdks_dir().join(&dir_name);

    if final_dir.exists() {
        let installed = list_installed_jdks(paths)?;
        if let Some(existing) = installed.into_iter().find(|j| j.dir_name == dir_name) {
            eprintln!(
                "JDK {} já está instalada em {}.",
                existing.spec_string(),
                existing.path.display()
            );
            return Ok(existing);
        }
    }

    eprintln!(
        "Resolvido: {}@{} ({}) [{}]",
        pkg.distribution, clean_ver, pkg.filename, platform
    );

    let details = client.fetch_package_details(&pkg.id).await?;
    let expected_sha256 = client.resolve_sha256(&details).await?;
    if expected_sha256.is_none() {
        eprintln!(
            "Aviso: a API da Foojay não forneceu checksum SHA-256 para {}; prosseguindo sem verificação.",
            details.filename
        );
    }

    let archive_name = if details.filename.is_empty() {
        pkg.filename.clone()
    } else {
        details.filename.clone()
    };

    let archive_path = download_and_verify(
        client.http_client(),
        &details.direct_download_uri,
        &archive_name,
        &paths.archives_dir(),
        expected_sha256.as_deref(),
        pkg.known_size(),
    )
    .await?;

    eprintln!("Extraindo para {}...", final_dir.display());
    let extracted_res =
        extract_archive_atomically(&archive_path, &paths.staging_dir(), &final_dir, false).await;
    let _ = fs::remove_file(&archive_path);
    let installed_path = extracted_res?;

    let installed = list_installed_jdks(paths)?;
    let installed_jdk = installed
        .iter()
        .find(|j| j.dir_name == dir_name)
        .cloned()
        .ok_or_else(|| {
            BeanError::InvalidArchive(format!(
                "O diretório extraído '{}' não contém um executável Java válido.",
                installed_path.display()
            ))
        })?;

    if installed.len() == 1 && get_current_global_jdk(paths)?.is_none() {
        set_current_global_jdk(paths, &installed_jdk.path)?;
        eprintln!(
            "Definida como JDK padrão global em {} -> {}",
            paths.current_link().display(),
            installed_jdk.path.display()
        );
    }

    Ok(installed_jdk)
}

async fn handle_use(
    paths: &BeanPaths,
    config: &GlobalConfig,
    cwd: &Path,
    raw_spec: &str,
) -> Result<(), BeanError> {
    let spec = JdkSpec::parse(raw_spec)?;
    let installed = list_installed_jdks(paths)?;

    let jdk = match resolve_installed_jdk(&installed, &spec, &config.default_distribution, true) {
        Ok(found) => found,
        Err(BeanError::JdkNotInstalled(_)) => {
            if confirm_install_if_interactive(&spec)? {
                handle_install(paths, config, raw_spec, false).await?
            } else {
                return Err(BeanError::JdkNotInstalled(spec.to_string()));
            }
        }
        Err(err) => return Err(err),
    };

    let pinned_spec = jdk.spec_string();
    let manifest_path = write_project_toolchain_value(cwd, "jdk", &pinned_spec)?;
    println!(
        "Projeto configurado em {} para usar JDK {}.",
        manifest_path.display(),
        pinned_spec
    );
    Ok(())
}

fn handle_default(paths: &BeanPaths, config: &GlobalConfig, raw_spec: &str) -> Result<(), BeanError> {
    let spec = JdkSpec::parse(raw_spec)?;
    let installed = list_installed_jdks(paths)?;
    let jdk = resolve_installed_jdk(&installed, &spec, &config.default_distribution, true)?;

    set_current_global_jdk(paths, &jdk.path)?;
    println!(
        "JDK padrão global atualizada: {} -> {}",
        paths.current_link().display(),
        jdk.path.display()
    );
    Ok(())
}

fn handle_remove(paths: &BeanPaths, config: &GlobalConfig, raw_spec: &str) -> Result<(), BeanError> {
    let spec = JdkSpec::parse(raw_spec)?;
    let installed = list_installed_jdks(paths)?;
    let target = resolve_installed_jdk(&installed, &spec, &config.default_distribution, false)?;

    let was_current =
        get_current_global_jdk(paths)?.is_some_and(|cur| cur.dir_name == target.dir_name);

    // No Windows, remover a NTFS junction antes da pasta alvo garante exclusão limpa.
    if was_current {
        clear_current_global_jdk(paths)?;
    }

    fs::remove_dir_all(&target.path).map_err(BeanError::Io)?;
    println!(
        "JDK removida: {} ({})",
        target.spec_string(),
        target.path.display()
    );

    if was_current {
        let remaining = list_installed_jdks(paths)?;
        if let Some(next_default) = remaining.first() {
            set_current_global_jdk(paths, &next_default.path)?;
            eprintln!(
                "Aviso: a JDK padrão anterior foi removida. ~/.bean/current agora aponta para {}.",
                next_default.spec_string()
            );
        } else {
            eprintln!(
                "Aviso: a JDK padrão anterior foi removida e não há outras JDKs instaladas; ~/.bean/current foi limpo."
            );
        }
    }

    Ok(())
}

fn handle_env(
    paths: &BeanPaths,
    config: &GlobalConfig,
    cwd: &Path,
    shell_override: Option<ShellKind>,
) -> Result<(), BeanError> {
    let installed = list_installed_jdks(paths)?;
    let active = resolve_active_jdk(paths, config, cwd, &installed)?;
    let shell = shell_override.unwrap_or_else(detect_shell);
    print!("{}", format_shell_env(&active.java_home, shell)?);
    Ok(())
}

async fn fetch_or_load_catalog(
    paths: &BeanPaths,
    config: &GlobalConfig,
    platform: &Platform,
    refresh: bool,
) -> Result<Vec<JdkPackage>, BeanError> {
    if !refresh && let Some(cached) = load_cached_catalog(paths, platform, config.cache_ttl_hours) {
        return Ok(cached);
    }

    let client = FoojayClient::new()?;
    let packages = client.fetch_catalog(platform, None).await?;
    save_cached_catalog(paths, platform, &packages)?;
    Ok(packages)
}

fn resolve_active_jdk(
    paths: &BeanPaths,
    config: &GlobalConfig,
    cwd: &Path,
    installed: &[InstalledJdk],
) -> Result<InstalledJdk, BeanError> {
    if let Some((manifest, raw_spec)) = find_project_toolchain_value(cwd, "jdk")? {
        let spec = JdkSpec::parse(&raw_spec)?;
        return resolve_installed_jdk(installed, &spec, &config.default_distribution, true).map_err(
            |err| match err {
                BeanError::JdkNotInstalled(_) => BeanError::ProjectJdkNotInstalled {
                    manifest,
                    spec: raw_spec,
                },
                other => other,
            },
        );
    }

    get_current_global_jdk(paths)?.ok_or(BeanError::NoActiveJdk)
}

/// Resolve a JDK ativa com precedência estrita:
/// 1) `--jdk <SPEC>` na CLI;
/// 2) `[toolchain].jdk` no `Bean.toml` local/ancestral;
/// 3) symlink/junction global `~/.bean/current`.
pub fn resolve_jdk_with_precedence(
    paths: &BeanPaths,
    config: &GlobalConfig,
    cli_jdk_override: Option<&str>,
    start_dir: &Path,
) -> Result<InstalledJdk, BeanError> {
    let installed = list_installed_jdks(paths)?;

    if let Some(raw_spec) = cli_jdk_override {
        let spec = JdkSpec::parse(raw_spec)?;
        return resolve_installed_jdk(&installed, &spec, &config.default_distribution, true);
    }

    resolve_active_jdk(paths, config, start_dir, &installed)
}

fn resolve_active_jdk_best_effort(
    paths: &BeanPaths,
    config: &GlobalConfig,
    cwd: &Path,
    installed: &[InstalledJdk],
) -> Option<InstalledJdk> {
    match resolve_active_jdk(paths, config, cwd, installed) {
        Ok(jdk) => Some(jdk),
        Err(BeanError::NoActiveJdk) => None,
        Err(err) => {
            eprintln!("Aviso: {err}");
            None
        }
    }
}

fn confirm_install_if_interactive(spec: &JdkSpec) -> Result<bool, BeanError> {
    if !io::stdin().is_terminal() {
        eprintln!(
            "JDK '{spec}' não está instalada localmente. Iniciando instalação automática..."
        );
        return Ok(true);
    }

    eprint!("A JDK '{spec}' não está instalada localmente. Deseja instalá-la agora? [S/n] ");
    io::stderr().flush().map_err(BeanError::Io)?;

    let mut input = String::new();
    io::stdin().read_line(&mut input).map_err(BeanError::Io)?;
    let answer = input.trim().to_ascii_lowercase();
    Ok(answer.is_empty() || answer == "s" || answer == "sim" || answer == "y" || answer == "yes")
}

/// Formata as instruções de exportação `JAVA_HOME` e `PATH` para o shell selecionado.
pub fn format_shell_env(java_home: &Path, shell: ShellKind) -> Result<String, BeanError> {
    let home_str = java_home.to_string_lossy();
    let bin_dir = java_home.join("bin");
    let path_line = format_path_prepend(&[bin_dir], shell)?;

    let home_line = match shell {
        ShellKind::Sh | ShellKind::Bash | ShellKind::Zsh => {
            let escaped = home_str.replace('\\', "\\\\").replace('"', "\\\"");
            format!("export JAVA_HOME=\"{escaped}\"\n")
        }
        ShellKind::Fish => {
            let escaped = home_str.replace('\\', "\\\\").replace('"', "\\\"");
            format!("set -gx JAVA_HOME \"{escaped}\"\n")
        }
        ShellKind::Powershell => {
            let escaped = home_str.replace('"', "`\"");
            format!("$env:JAVA_HOME = \"{escaped}\"\n")
        }
    };

    Ok(format!("{home_line}{path_line}"))
}

struct ListRow {
    distribution: String,
    java_version: String,
    support: String,
    status: String,
}

fn print_jdk_table(rows: &[ListRow]) {
    let mut grouped: BTreeMap<String, Vec<&ListRow>> = BTreeMap::new();
    for row in rows {
        grouped
            .entry(row.distribution.clone())
            .or_default()
            .push(row);
    }

    for list in grouped.values_mut() {
        list.sort_by(|a, b| compare_versions(&b.java_version, &a.java_version));
    }

    let distro_w = rows
        .iter()
        .map(|r| r.distribution.len())
        .max()
        .unwrap_or(12)
        .max("Distribuição".len());
    let ver_w = rows
        .iter()
        .map(|r| r.java_version.len())
        .max()
        .unwrap_or(11)
        .max("Versão Java".len());
    let sup_w = rows
        .iter()
        .map(|r| r.support.len())
        .max()
        .unwrap_or(7)
        .max("Suporte".len());
    let status_w = "Status".len().max(3);

    println!(
        "{:<distro_w$} | {:<ver_w$} | {:<sup_w$} | {:<status_w$}",
        "Distribuição", "Versão Java", "Suporte", "Status"
    );
    println!(
        "{:-<distro_w$}-+-{:-<ver_w$}-+-{:-<sup_w$}-+-{:-<status_w$}",
        "", "", "", ""
    );

    let total_groups = grouped.len();
    for (idx, (_distro, group_rows)) in grouped.into_iter().enumerate() {
        for row in group_rows {
            println!(
                "{:<distro_w$} | {:<ver_w$} | {:<sup_w$} | {:<status_w$}",
                row.distribution, row.java_version, row.support, row.status
            );
        }
        if idx + 1 < total_groups {
            println!(
                "{:-<distro_w$}-+-{:-<ver_w$}-+-{:-<sup_w$}-+-{:-<status_w$}",
                "", "", "", ""
            );
        }
    }

    println!("\nLegenda: >>> = ativa | * = instalada localmente");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn formats_env_for_supported_shells() {
        let java_home = PathBuf::from("/home/user/.bean/jdks/temurin-21.0.5");
        let bash = format_shell_env(&java_home, ShellKind::Bash).unwrap();
        assert!(bash.contains("export JAVA_HOME=\"/home/user/.bean/jdks/temurin-21.0.5\""));
        assert!(bash.contains("export PATH=\"/home/user/.bean/jdks/temurin-21.0.5/bin:$PATH\""));

        let fish = format_shell_env(&java_home, ShellKind::Fish).unwrap();
        assert!(fish.contains("set -gx JAVA_HOME \"/home/user/.bean/jdks/temurin-21.0.5\""));
        assert!(fish.contains("set -gx PATH \"/home/user/.bean/jdks/temurin-21.0.5/bin\" $PATH"));

        let ps = format_shell_env(&java_home, ShellKind::Powershell).unwrap();
        assert!(ps.contains("$env:JAVA_HOME = \"/home/user/.bean/jdks/temurin-21.0.5\""));
        assert!(ps.contains("$env:PATH = \"/home/user/.bean/jdks/temurin-21.0.5/bin;$env:PATH\""));
    }
}
