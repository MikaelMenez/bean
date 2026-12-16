pub mod cache;
pub mod coord;
pub mod lockfile;
pub mod pom;
pub mod resolver;

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use std::sync::atomic::{AtomicU64, Ordering};

use futures_util::stream::{self, StreamExt};
use indicatif::{ProgressBar, ProgressStyle};
use toml_edit::{DocumentMut, Item, Table, Value};

use crate::cli::{AddArgs, RemoveArgs, SyncArgs};
use crate::config::BeanPaths;
use crate::deps::cache::MavenCacheClient;
use crate::deps::coord::{GroupArtifact, MavenCoord, parse_add_spec, parse_remove_spec};
use crate::deps::lockfile::{LockedPackage, Lockfile};
use crate::deps::resolver::{RootDependency, resolve_and_lock};
use crate::error::BeanError;
use crate::project::{DependencySpec, Manifest};

const MAX_CONCURRENT_JARS: usize = 16;

/// Executa `bean add <COORD>... [--dev]`.
pub async fn run_add(args: AddArgs) -> Result<(), BeanError> {
    let paths = BeanPaths::resolve()?;
    let cwd = std::env::current_dir().map_err(BeanError::Io)?;
    let (project_root, manifest) = Manifest::discover(&cwd)?;
    let manifest_path = project_root.join("Bean.toml");

    let extra_repos = read_ordered_repo_urls(&manifest_path, &manifest);
    let client = MavenCacheClient::new(paths.clone(), &extra_repos)?;

    let raw_toml = fs::read_to_string(&manifest_path).map_err(BeanError::Io)?;
    let mut doc: DocumentMut = raw_toml.parse().map_err(|e: toml_edit::TomlError| BeanError::TomlEdit {
        path: manifest_path.clone(),
        message: e.to_string(),
    })?;

    let section = if args.dev {
        "dev-dependencies"
    } else {
        "dependencies"
    };

    let mut added_summary = Vec::new();
    for raw_coord in &args.coords {
        let (ga, opt_ver) = parse_add_spec(raw_coord)?;
        let version = match opt_ver {
            Some(v) => v,
            None => client.fetch_latest_version(&ga).await?,
        };
        let coord = MavenCoord::new(&ga.group, &ga.artifact, &version);

        // Valida existência real do artefato antes de editar o Bean.toml.
        let (_xml, repo) = client.fetch_pom_xml(&coord).await?;
        upsert_toml_dependency(&mut doc, section, &ga.key(), &version, &manifest_path)?;
        added_summary.push((coord, repo));
    }

    atomic_write_text(&manifest_path, &doc.to_string())?;

    let updated_manifest = Manifest::from_file(&manifest_path)?;
    let lockfile = resolve_manifest_to_lockfile(&project_root, &updated_manifest, &client).await?;
    lockfile.save_atomic(&project_root.join("Bean.lock"))?;

    for (coord, repo) in added_summary {
        println!("Adicionada {coord} em [{section}] (origem: {repo}).");
    }
    println!(
        "Bean.lock atualizado ({} pacotes).",
        lockfile.package.len()
    );
    Ok(())
}

/// Executa `bean remove <COORD>... [--dev]`.
pub async fn run_remove(args: RemoveArgs) -> Result<(), BeanError> {
    let paths = BeanPaths::resolve()?;
    let cwd = std::env::current_dir().map_err(BeanError::Io)?;
    let (project_root, _manifest) = Manifest::discover(&cwd)?;
    let manifest_path = project_root.join("Bean.toml");

    let raw_toml = fs::read_to_string(&manifest_path).map_err(BeanError::Io)?;
    let mut doc: DocumentMut = raw_toml.parse().map_err(|e: toml_edit::TomlError| BeanError::TomlEdit {
        path: manifest_path.clone(),
        message: e.to_string(),
    })?;

    let section = if args.dev {
        "dev-dependencies"
    } else {
        "dependencies"
    };

    let mut removed_any = false;
    for raw_coord in &args.coords {
        let ga = parse_remove_spec(raw_coord)?;
        let key = ga.key();
        if remove_toml_dependency(&mut doc, section, &key) {
            println!("Removida {key} de [{section}].");
            removed_any = true;
        } else {
            eprintln!("Aviso: dependência '{key}' não encontrada em [{section}].");
        }
    }

    if !removed_any {
        return Ok(());
    }

    atomic_write_text(&manifest_path, &doc.to_string())?;

    let updated_manifest = Manifest::from_file(&manifest_path)?;
    let extra_repos = read_ordered_repo_urls(&manifest_path, &updated_manifest);
    let client = MavenCacheClient::new(paths, &extra_repos)?;

    let lockfile = resolve_manifest_to_lockfile(&project_root, &updated_manifest, &client).await?;
    lockfile.save_atomic(&project_root.join("Bean.lock"))?;
    println!(
        "Bean.lock atualizado ({} pacotes restantes; cache global preservado).",
        lockfile.package.len()
    );
    Ok(())
}

/// Executa `bean sync [--locked]`.
pub async fn run_sync(args: SyncArgs) -> Result<(), BeanError> {
    let paths = BeanPaths::resolve()?;
    let cwd = std::env::current_dir().map_err(BeanError::Io)?;
    let (project_root, manifest) = Manifest::discover(&cwd)?;

    let lockfile = sync_project_dependencies(&project_root, &manifest, &paths, args.locked, false).await?;
    println!(
        "Dependências sincronizadas ({} pacotes em Bean.lock).",
        lockfile.package.len()
    );
    Ok(())
}

/// Executa `bean update`.
pub async fn run_update() -> Result<(), BeanError> {
    let paths = BeanPaths::resolve()?;
    let cwd = std::env::current_dir().map_err(BeanError::Io)?;
    let (project_root, manifest) = Manifest::discover(&cwd)?;

    let lockfile = sync_project_dependencies(&project_root, &manifest, &paths, false, true).await?;
    println!(
        "Bean.lock atualizado ({} pacotes resolvidos).",
        lockfile.package.len()
    );
    Ok(())
}

/// API pública para `bean build` e `bean run`:
/// garante `Bean.lock` sincronizado, baixa qualquer `.jar` ausente validando SHA-256
/// e retorna os caminhos absolutos locais prontos para o `-cp`.
#[allow(dead_code)]
pub async fn resolve_classpath(
    project_root: &Path,
    include_dev: bool,
) -> Result<Vec<PathBuf>, BeanError> {
    let paths = BeanPaths::resolve()?;
    resolve_classpath_with_paths(project_root, include_dev, &paths).await
}

pub async fn resolve_classpath_with_paths(
    project_root: &Path,
    include_dev: bool,
    paths: &BeanPaths,
) -> Result<Vec<PathBuf>, BeanError> {
    let manifest_path = project_root.join("Bean.toml");
    let manifest = Manifest::from_file(&manifest_path)?;
    let lockfile = sync_project_dependencies(project_root, &manifest, paths, false, false).await?;

    let jars_root = paths.cache_jars_dir();
    let mut jar_paths = Vec::new();
    for pkg in &lockfile.package {
        if !include_dev && pkg.scope != "compile" {
            continue;
        }
        // Pacotes POM-only possuem `sha256 == ""` e não geram arquivo `.jar`.
        if pkg.sha256.is_empty() {
            continue;
        }
        jar_paths.push(pkg.coord().cache_jar_path(&jars_root));
    }

    jar_paths.sort();
    jar_paths.dedup();
    Ok(jar_paths)
}

/// Formata lista de JARs como string de `-cp` usando o separador nativo (`:` no Unix, `;` no Windows).
#[allow(dead_code)]
pub fn format_classpath(jars: &[PathBuf]) -> Result<OsString, BeanError> {
    std::env::join_paths(jars).map_err(BeanError::JoinPaths)
}

pub(crate) async fn sync_project_dependencies(
    project_root: &Path,
    manifest: &Manifest,
    paths: &BeanPaths,
    locked: bool,
    force_resolve: bool,
) -> Result<Lockfile, BeanError> {
    let extra_repos = read_ordered_repo_urls(&project_root.join("Bean.toml"), manifest);
    let client = MavenCacheClient::new(paths.clone(), &extra_repos)?;
    let lock_path = project_root.join("Bean.lock");

    if !force_resolve && lock_path.is_file() {
        let lockfile = Lockfile::from_file(&lock_path)?;
        if lockfile.is_synced_with(manifest) {
            ensure_lockfile_jars(&client, &lockfile).await?;
            return Ok(lockfile);
        }
        if locked {
            return Err(BeanError::LockfileOutOfDate);
        }
    } else if locked {
        return Err(BeanError::LockfileOutOfDate);
    }

    let lockfile = resolve_manifest_to_lockfile(project_root, manifest, &client).await?;
    lockfile.save_atomic(&lock_path)?;
    Ok(lockfile)
}

async fn ensure_lockfile_jars(
    client: &MavenCacheClient,
    lockfile: &Lockfile,
) -> Result<(), BeanError> {
    let targets: Vec<&LockedPackage> = lockfile
        .package
        .iter()
        .filter(|p| !p.sha256.is_empty())
        .collect();

    if targets.is_empty() {
        return Ok(());
    }

    let pb = ProgressBar::new(targets.len() as u64);
    pb.set_style(
        ProgressStyle::with_template(
            "{spinner:.green} {msg} [{elapsed_precise}] [{wide_bar:.cyan/blue}] {pos}/{len} JARs",
        )
        .unwrap_or_else(|_| ProgressStyle::default_bar())
        .progress_chars("=> "),
    );
    pb.set_message("Verificando/baixando cache Maven");

    let pb_ref = Some(&pb);
    let results: Vec<Result<(), BeanError>> = stream::iter(targets.into_iter().map(|pkg| async move {
        let coord = pkg.coord();
        let (_path, _sha) = client
            .ensure_jar_cached(&coord, Some(&pkg.repository), Some(&pkg.sha256), pb_ref)
            .await?;
        Ok(())
    }))
    .buffer_unordered(MAX_CONCURRENT_JARS)
    .collect()
    .await;

    pb.finish_and_clear();
    for res in results {
        res?;
    }
    Ok(())
}

async fn resolve_manifest_to_lockfile(
    project_root: &Path,
    manifest: &Manifest,
    client: &MavenCacheClient,
) -> Result<Lockfile, BeanError> {
    let (compile_keys, dev_keys) = read_ordered_root_keys(&project_root.join("Bean.toml"), manifest);

    let compile_roots = build_root_deps(&compile_keys, &manifest.dependencies)?;
    let dev_roots = build_root_deps(&dev_keys, &manifest.dev_dependencies)?;

    resolve_and_lock(client, compile_roots, dev_roots).await
}

fn build_root_deps(
    ordered_keys: &[String],
    map: &BTreeMap<String, DependencySpec>,
) -> Result<Vec<RootDependency>, BeanError> {
    let mut roots = Vec::with_capacity(ordered_keys.len());
    for key in ordered_keys {
        let Some(spec) = map.get(key) else {
            continue;
        };
        let ga = GroupArtifact::parse(key)?;
        let coord = MavenCoord::new(ga.group, ga.artifact, spec.version());
        let mut excludes = HashSet::new();
        if let DependencySpec::Detailed(det) = spec {
            for ex in &det.excludes {
                excludes.insert(GroupArtifact::parse(ex)?);
            }
        }
        roots.push(RootDependency {
            coord,
            excludes,
        });
    }
    Ok(roots)
}

/// Lê a ordem de declaração de `[dependencies]` e `[dev-dependencies]` preservada no arquivo `Bean.toml`.
fn read_ordered_root_keys(manifest_path: &Path, manifest: &Manifest) -> (Vec<String>, Vec<String>) {
    if let Ok(content) = fs::read_to_string(manifest_path)
        && let Ok(doc) = content.parse::<DocumentMut>()
    {
        let collect_keys = |section: &str, fallback: &BTreeMap<String, DependencySpec>| {
            if let Some(table) = doc.get(section).and_then(|i| i.as_table()) {
                let mut keys: Vec<String> = table.iter().map(|(k, _)| k.to_string()).collect();
                for k in fallback.keys() {
                    if !keys.contains(k) {
                        keys.push(k.clone());
                    }
                }
                keys
            } else {
                fallback.keys().cloned().collect()
            }
        };
        return (
            collect_keys("dependencies", &manifest.dependencies),
            collect_keys("dev-dependencies", &manifest.dev_dependencies),
        );
    }

    (
        manifest.dependencies.keys().cloned().collect(),
        manifest.dev_dependencies.keys().cloned().collect(),
    )
}

/// Lê as URLs de `[repositories]` preservando a ordem declarada em `Bean.toml`.
fn read_ordered_repo_urls(manifest_path: &Path, manifest: &Manifest) -> Vec<String> {
    if let Ok(content) = fs::read_to_string(manifest_path)
        && let Ok(doc) = content.parse::<DocumentMut>()
        && let Some(table) = doc.get("repositories").and_then(|i| i.as_table())
    {
        let mut urls: Vec<String> = table
            .iter()
            .filter_map(|(_, item)| item.as_str().map(ToString::to_string))
            .collect();
        for url in manifest.repositories.values() {
            if !urls.contains(url) {
                urls.push(url.clone());
            }
        }
        return urls;
    }

    manifest.repositories.values().cloned().collect()
}

fn upsert_toml_dependency(
    doc: &mut DocumentMut,
    section: &str,
    key: &str,
    version: &str,
    manifest_path: &Path,
) -> Result<(), BeanError> {
    if !doc.contains_key(section) {
        doc[section] = Item::Table(Table::new());
    }

    let table = doc[section]
        .as_table_mut()
        .ok_or_else(|| BeanError::TomlEdit {
            path: manifest_path.to_path_buf(),
            message: format!("A seção `[{section}]` não é uma tabela TOML válida."),
        })?;

    if let Some(existing) = table.get_mut(key) {
        if let Some(inline) = existing.as_inline_table_mut() {
            inline.insert("version", Value::from(version));
            return Ok(());
        }
        if let Some(subtable) = existing.as_table_mut() {
            subtable["version"] = toml_edit::value(version);
            return Ok(());
        }
    }

    table[key] = toml_edit::value(version);
    Ok(())
}

fn remove_toml_dependency(doc: &mut DocumentMut, section: &str, key: &str) -> bool {
    let Some(table) = doc.get_mut(section).and_then(|i| i.as_table_mut()) else {
        return false;
    };
    let removed = table.remove(key).is_some();
    if removed && table.is_empty() {
        doc.remove(section);
    }
    removed
}

static TOML_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn atomic_write_text(path: &Path, content: &str) -> Result<(), BeanError> {
    let normalized = content.replace("\r\n", "\n");
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let seq = TOML_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp.{}.{}.{}",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Bean.toml"),
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        seq
    );
    let tmp_path = parent.join(tmp_name);
    fs::write(&tmp_path, normalized.as_bytes()).map_err(BeanError::Io)?;
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(BeanError::Io(err));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn toml_edit_preserves_comments_and_inline_excludes() {
        let raw = r#"# Comentário inicial do projeto
[project]
name = "demo"
version = "0.1.0"

[dependencies]
# Dependência importante
"com.fasterxml.jackson.core:jackson-databind" = { version = "2.18.0", excludes = ["com.fasterxml.jackson.core:jackson-annotations"] }
"#;
        let mut doc: DocumentMut = raw.parse().unwrap();
        upsert_toml_dependency(
            &mut doc,
            "dependencies",
            "com.fasterxml.jackson.core:jackson-databind",
            "2.18.1",
            Path::new("Bean.toml"),
        )
        .unwrap();
        upsert_toml_dependency(
            &mut doc,
            "dependencies",
            "org.slf4j:slf4j-api",
            "2.0.16",
            Path::new("Bean.toml"),
        )
        .unwrap();

        let out = doc.to_string();
        assert!(out.contains("# Comentário inicial do projeto"));
        assert!(out.contains("# Dependência importante"));
        assert!(out.contains("version = \"2.18.1\""));
        assert!(out.contains("excludes = [\"com.fasterxml.jackson.core:jackson-annotations\"]"));
        assert!(out.contains("\"org.slf4j:slf4j-api\" = \"2.0.16\""));

        assert!(remove_toml_dependency(
            &mut doc,
            "dependencies",
            "org.slf4j:slf4j-api"
        ));
        assert!(!doc.to_string().contains("slf4j-api"));
    }

    #[tokio::test]
    async fn resolve_classpath_uses_lockfile_fast_path_and_joins_paths() {
        let tmp = tempdir().unwrap();
        let bean_home = BeanPaths::from_root(tmp.path().join(".bean"));
        bean_home.ensure_layout().unwrap();

        let proj = tmp.path().join("app");
        fs::create_dir_all(&proj).unwrap();

        let jar_coord = MavenCoord::new("org.slf4j", "slf4j-api", "2.0.16");
        let jar_path = jar_coord.cache_jar_path(&bean_home.cache_jars_dir());
        fs::create_dir_all(jar_path.parent().unwrap()).unwrap();
        fs::write(&jar_path, b"fake-slf4j-jar").unwrap();
        let sha = cache::compute_file_sha256_readonly(&jar_path).unwrap();

        fs::write(
            proj.join("Bean.toml"),
            r#"[project]
name = "app"
version = "0.1.0"

[dependencies]
"org.slf4j:slf4j-api" = "2.0.16"
"#,
        )
        .unwrap();

        let lock = Lockfile {
            version: 1,
            package: vec![LockedPackage {
                group: "org.slf4j".to_string(),
                artifact: "slf4j-api".to_string(),
                version: "2.0.16".to_string(),
                scope: "compile".to_string(),
                sha256: sha,
                repository: cache::MAVEN_CENTRAL_URL.to_string(),
                dependencies: vec![],
            }],
        };
        lock.save_atomic(&proj.join("Bean.lock")).unwrap();

        let cp_jars = resolve_classpath_with_paths(&proj, false, &bean_home)
            .await
            .unwrap();
        assert_eq!(cp_jars, vec![jar_path]);
        let joined = format_classpath(&cp_jars).unwrap();
        assert!(!joined.is_empty());
    }
}
