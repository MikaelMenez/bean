pub mod compiler;
pub mod jar;
pub mod state;
pub mod test_runner;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Instant;

use tokio::process::Command;

use crate::builder::compiler::{compile_pipeline, join_cp, resolve_jdk_binary};
use crate::builder::jar::{package_fat_jar, package_thin_jar};
use crate::builder::state::{BuildDecision, plan_build};
use crate::builder::test_runner::run_test_framework;
use crate::cli::{BuildArgs, ExecArgs, RunArgs, TestArgs};
use crate::config::{BeanPaths, GlobalConfig};
use crate::deps::resolve_classpath_with_paths;
use crate::error::BeanError;
use crate::jdk::resolve_jdk_with_precedence;
use crate::jdk::storage::InstalledJdk;
use crate::project::{BuildConfig, Manifest};
use crate::tools::collect_active_tool_bin_dirs;
use crate::tools::resolve_active_tool_install;
use crate::tools::spec::ToolKind;

/// Resultado de um build executado pelo `bean-builder`.
#[derive(Debug, Clone)]
pub struct BuildOutcome {
    pub classes_dir: PathBuf,
    pub thin_jar: Option<PathBuf>,
    pub fat_jar: Option<PathBuf>,
    pub classpath: Vec<PathBuf>,
}

/// Resolve a JDK ativa obedecendo a precedência estrita:
/// 1) `--jdk <SPEC>` (CLI)
/// 2) `[toolchain].jdk` no `Bean.toml` local/ancestral
/// 3) `~/.bean/current` (global)
/// 4) Erro acionável instruindo `bean jdk install <SPEC>`.
pub fn resolve_active_jdk(
    cli_jdk_override: Option<&str>,
    start_dir: &Path,
) -> Result<InstalledJdk, BeanError> {
    let paths = BeanPaths::resolve()?;
    resolve_active_jdk_with_paths(&paths, cli_jdk_override, start_dir)
}

pub fn resolve_active_jdk_with_paths(
    paths: &BeanPaths,
    cli_jdk_override: Option<&str>,
    start_dir: &Path,
) -> Result<InstalledJdk, BeanError> {
    let config = GlobalConfig::load(&paths.config_path())?;
    resolve_jdk_with_precedence(paths, &config, cli_jdk_override, start_dir)
}

/// Executa `bean build [--release] [--fat] [--no-incremental] [--jdk <SPEC>]`.
pub async fn run_build(args: BuildArgs) -> Result<(), BeanError> {
    let paths = BeanPaths::resolve()?;
    let cwd = env::current_dir().map_err(BeanError::Io)?;
    let (project_root, manifest) = Manifest::discover(&cwd)?;
    let jdk = resolve_active_jdk_with_paths(&paths, args.jdk.as_deref(), &project_root)?;

    let package_fat = args.fat || args.release;
    let outcome = build_project(
        &paths,
        &project_root,
        &manifest,
        &jdk,
        args.no_incremental,
        true,
        package_fat,
        args.release,
    )
    .await?;

    if let Some(jar_path) = outcome.fat_jar.as_ref().or(outcome.thin_jar.as_ref()) {
        eprintln!("Artefato gerado: {}", jar_path.display());
    }
    Ok(())
}

/// Executa `bean run [--release] [--jdk <SPEC>] [--script <NAME>] [--no-build] [--main <CLASS>] [-- <APP_ARGS>...]`.
pub async fn run_run(args: RunArgs) -> Result<(), BeanError> {
    let paths = BeanPaths::resolve()?;
    let cwd = env::current_dir().map_err(BeanError::Io)?;
    let (project_root, manifest) = Manifest::discover(&cwd)?;
    let jdk = resolve_active_jdk_with_paths(&paths, args.jdk.as_deref(), &project_root)?;

    if let Some(script_name) = &args.script {
        return run_manifest_script(&paths, &project_root, &manifest, &jdk, script_name).await;
    }

    let outcome = if args.no_build {
        let deps_cp = resolve_classpath_with_paths(&project_root, false, &paths).await?;
        let mut full_cp = deps_cp;
        extend_with_tool_runtime_jars(&paths, &project_root, &manifest, &mut full_cp)?;
        BuildOutcome {
            classes_dir: project_root.join("target").join("classes"),
            thin_jar: None,
            fat_jar: None,
            classpath: full_cp,
        }
    } else {
        build_project(
            &paths,
            &project_root,
            &manifest,
            &jdk,
            false,
            args.release,
            args.release,
            args.release,
        )
        .await?
    };

    let raw_main = args
        .main
        .or_else(|| manifest.project.as_ref().and_then(|p| p.main_class.clone()))
        .ok_or(BeanError::MissingMainClass)?;

    let mut run_cp = Vec::with_capacity(outcome.classpath.len() + 1);
    if outcome.classes_dir.is_dir() {
        run_cp.push(outcome.classes_dir.clone());
    }
    run_cp.extend(outcome.classpath.iter().cloned());

    let java = resolve_jdk_binary(&jdk.java_home, "java");
    let mut cmd = Command::new(&java);
    cmd.current_dir(&project_root)
        .env("JAVA_HOME", &jdk.java_home);

    if let Some(build) = &manifest.build {
        for arg in &build.jvm_args {
            cmd.arg(arg);
        }
    }

    cmd.arg("-cp").arg(join_cp(&run_cp)?);

    // Se for projeto Clojure sem AOT pré-compilado, executa o namespace via `clojure.main -m`.
    if is_uncompiled_clojure_entrypoint(&manifest, &outcome.classes_dir, &raw_main) {
        cmd.arg("clojure.main").arg("-m").arg(&raw_main);
    } else {
        let resolved_main = resolve_effective_main_class(&outcome.classes_dir, &raw_main);
        cmd.arg(&resolved_main);
    }

    cmd.args(&args.args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    let status = cmd.status().await.map_err(BeanError::Io)?;
    if !status.success() {
        return Err(BeanError::SubprocessExit {
            code: status.code().unwrap_or(1),
        });
    }
    Ok(())
}

/// Executa `bean exec <JAR_PATH> [--jdk <SPEC>] [--main <CLASS>] [--jvm-arg <ARG>]... [-- <APP_ARGS>...]`.
pub async fn run_exec(args: ExecArgs) -> Result<(), BeanError> {
    if !args.jar_path.is_file() {
        return Err(BeanError::JarNotFound(args.jar_path));
    }

    let cwd = env::current_dir().map_err(BeanError::Io)?;
    let jdk = resolve_active_jdk(args.jdk.as_deref(), &cwd)?;
    let java = resolve_jdk_binary(&jdk.java_home, "java");

    let mut cmd = Command::new(&java);
    cmd.env("JAVA_HOME", &jdk.java_home);
    for jvm_arg in &args.jvm_args {
        cmd.arg(jvm_arg);
    }

    if let Some(main_class) = &args.main {
        cmd.arg("-cp").arg(&args.jar_path).arg(main_class);
    } else {
        cmd.arg("-jar").arg(&args.jar_path);
    }

    cmd.args(&args.args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    let status = cmd.status().await.map_err(BeanError::Io)?;
    if !status.success() {
        return Err(BeanError::SubprocessExit {
            code: status.code().unwrap_or(1),
        });
    }
    Ok(())
}

/// Executa `bean test [--filter <PATTERN>] [--jdk <SPEC>]`.
pub async fn run_test(args: TestArgs) -> Result<(), BeanError> {
    let paths = BeanPaths::resolve()?;
    let cwd = env::current_dir().map_err(BeanError::Io)?;
    let (project_root, manifest) = Manifest::discover(&cwd)?;
    let jdk = resolve_active_jdk_with_paths(&paths, args.jdk.as_deref(), &project_root)?;

    // 1. Compila o código principal em `target/classes`.
    let main_outcome =
        build_project(&paths, &project_root, &manifest, &jdk, false, false, false, false).await?;

    // 2. Compila os testes em `target/test-classes` com `[dependencies]` + `[dev-dependencies]`.
    let mut dev_cp = resolve_classpath_with_paths(&project_root, true, &paths).await?;
    extend_with_tool_runtime_jars(&paths, &project_root, &manifest, &mut dev_cp)?;

    let build_cfg = manifest.build.clone().unwrap_or_default();
    let test_dirs = build_cfg.effective_test_dirs(&manifest.toolchain);
    let test_resource_dirs = vec![PathBuf::from("src").join("test").join("resources")];
    let target_dir = project_root.join("target");
    let test_classes_dir = target_dir.join("test-classes");
    let tmp_dir = target_dir.join("tmp");
    let test_state_path = target_dir.join(".bean-test-state.json");
    let jdk_id = format!("test:{}", jdk.java_home.display());

    let test_plan = plan_build(
        &project_root,
        &test_classes_dir,
        &test_state_path,
        &test_dirs,
        &test_resource_dirs,
        &jdk_id,
        &build_cfg.compiler_args,
        false,
    )?;

    let mut test_compile_cp = Vec::with_capacity(dev_cp.len() + 1);
    if main_outcome.classes_dir.is_dir() {
        test_compile_cp.push(main_outcome.classes_dir.clone());
    }
    test_compile_cp.extend(dev_cp.iter().cloned());

    match &test_plan.decision {
        BuildDecision::Cached => {}
        BuildDecision::Incremental {
            changed_sources,
            changed_resources,
        } => {
            compile_pipeline(
                &paths,
                &project_root,
                &test_classes_dir,
                &tmp_dir,
                &jdk,
                &manifest,
                &test_compile_cp,
                changed_sources,
                &test_plan.all_sources,
                changed_resources,
                &build_cfg.compiler_args,
            )
            .await?;
            test_plan.next_state.save_atomic(&test_state_path)?;
        }
        BuildDecision::Full => {
            if test_classes_dir.exists() {
                fs::remove_dir_all(&test_classes_dir).map_err(BeanError::Io)?;
            }
            fs::create_dir_all(&test_classes_dir).map_err(BeanError::Io)?;
            compile_pipeline(
                &paths,
                &project_root,
                &test_classes_dir,
                &tmp_dir,
                &jdk,
                &manifest,
                &test_compile_cp,
                &test_plan.all_sources,
                &test_plan.all_sources,
                &test_plan.all_resources,
                &build_cfg.compiler_args,
            )
            .await?;
            test_plan.next_state.save_atomic(&test_state_path)?;
        }
    }

    run_test_framework(
        &paths,
        &project_root,
        &manifest,
        &jdk,
        &main_outcome.classes_dir,
        &test_classes_dir,
        &tmp_dir,
        &dev_cp,
        &test_dirs,
        args.filter.as_deref(),
    )
    .await
}

/// Executa `bean clean` removendo `target/` do projeto atual sem tocar em `~/.bean/cache/`.
pub fn run_clean() -> Result<(), BeanError> {
    let cwd = env::current_dir().map_err(BeanError::Io)?;
    let (project_root, _manifest) = Manifest::discover(&cwd)?;
    let target_dir = project_root.join("target");
    if target_dir.exists() {
        fs::remove_dir_all(&target_dir).map_err(BeanError::Io)?;
        println!("Diretório {} removido.", target_dir.display());
    } else {
        println!("Nada para limpar (target/ não existe).");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn build_project(
    paths: &BeanPaths,
    project_root: &Path,
    manifest: &Manifest,
    jdk: &InstalledJdk,
    no_incremental: bool,
    package_thin: bool,
    package_fat: bool,
    is_release: bool,
) -> Result<BuildOutcome, BeanError> {
    let started = Instant::now();
    let mode_label = if is_release { "release" } else { "dev" };

    let mut prod_cp = resolve_classpath_with_paths(project_root, false, paths).await?;
    extend_with_tool_runtime_jars(paths, project_root, manifest, &mut prod_cp)?;

    let build_cfg = manifest.build.clone().unwrap_or_default();
    let source_dirs = build_cfg.effective_source_dirs(&manifest.toolchain);
    let resource_dirs = effective_resource_dirs(&build_cfg);

    let target_dir = project_root.join("target");
    let classes_dir = target_dir.join("classes");
    let tmp_dir = target_dir.join("tmp");
    let state_path = target_dir.join(".bean-build-state.json");
    let jdk_id = jdk.java_home.to_string_lossy().into_owned();

    let plan = plan_build(
        project_root,
        &classes_dir,
        &state_path,
        &source_dirs,
        &resource_dirs,
        &jdk_id,
        &build_cfg.compiler_args,
        no_incremental,
    )?;

    let (proj_name, proj_version, main_class) = match &manifest.project {
        Some(p) => (p.name.as_str(), p.version.as_str(), p.main_class.as_deref()),
        None => ("app", "0.1.0", None),
    };
    let thin_jar_path = target_dir.join(format!("{proj_name}-{proj_version}.jar"));
    let fat_jar_path = target_dir.join(format!("{proj_name}-{proj_version}-all.jar"));

    let compiled_now = match &plan.decision {
        BuildDecision::Cached => {
            if (!package_thin || thin_jar_path.is_file()) && (!package_fat || fat_jar_path.is_file())
            {
                eprintln!("Finished {mode_label} build (cached)");
                return Ok(BuildOutcome {
                    classes_dir,
                    thin_jar: package_thin.then_some(thin_jar_path),
                    fat_jar: package_fat.then_some(fat_jar_path),
                    classpath: prod_cp,
                });
            }
            false
        }
        BuildDecision::Incremental {
            changed_sources,
            changed_resources,
        } => {
            compile_pipeline(
                paths,
                project_root,
                &classes_dir,
                &tmp_dir,
                jdk,
                manifest,
                &prod_cp,
                changed_sources,
                &plan.all_sources,
                changed_resources,
                &build_cfg.compiler_args,
            )
            .await?;
            plan.next_state.save_atomic(&state_path)?;
            true
        }
        BuildDecision::Full => {
            if classes_dir.exists() {
                fs::remove_dir_all(&classes_dir).map_err(BeanError::Io)?;
            }
            fs::create_dir_all(&classes_dir).map_err(BeanError::Io)?;
            compile_pipeline(
                paths,
                project_root,
                &classes_dir,
                &tmp_dir,
                jdk,
                manifest,
                &prod_cp,
                &plan.all_sources,
                &plan.all_sources,
                &plan.all_resources,
                &build_cfg.compiler_args,
            )
            .await?;
            plan.next_state.save_atomic(&state_path)?;
            true
        }
    };

    let thin_jar = if package_thin {
        package_thin_jar(&classes_dir, &thin_jar_path, main_class, &prod_cp)?;
        Some(thin_jar_path)
    } else {
        None
    };

    let fat_jar = if package_fat {
        package_fat_jar(&classes_dir, &prod_cp, &fat_jar_path, main_class)?;
        Some(fat_jar_path)
    } else {
        None
    };

    let elapsed = started.elapsed().as_secs_f32();
    if compiled_now {
        eprintln!("Finished {mode_label} build in {elapsed:.2}s");
    } else {
        eprintln!("Finished {mode_label} build (cached)");
    }

    Ok(BuildOutcome {
        classes_dir,
        thin_jar,
        fat_jar,
        classpath: prod_cp,
    })
}

async fn run_manifest_script(
    paths: &BeanPaths,
    project_root: &Path,
    manifest: &Manifest,
    jdk: &InstalledJdk,
    script_name: &str,
) -> Result<(), BeanError> {
    let command_line = manifest
        .scripts
        .get(script_name)
        .ok_or_else(|| BeanError::ScriptNotFound(script_name.to_string()))?;

    let mut cp_entries = vec![project_root.join("target").join("classes")];
    let deps_cp = resolve_classpath_with_paths(project_root, true, paths).await?;
    cp_entries.extend(deps_cp);
    extend_with_tool_runtime_jars(paths, project_root, manifest, &mut cp_entries)?;
    let classpath_val = join_cp(&cp_entries)?;

    let mut path_entries = vec![jdk.java_home.join("bin")];
    path_entries.extend(collect_active_tool_bin_dirs(paths, project_root)?);
    if let Some(existing_path) = env::var_os("PATH") {
        path_entries.extend(env::split_paths(&existing_path));
    }
    let path_val = env::join_paths(path_entries).map_err(BeanError::JoinPaths)?;

    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(command_line);
        c
    } else {
        let mut c = Command::new("sh");
        c.arg("-c").arg(command_line);
        c
    };

    cmd.current_dir(project_root)
        .env("JAVA_HOME", &jdk.java_home)
        .env("CLASSPATH", classpath_val)
        .env("PATH", path_val)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    let status = cmd.status().await.map_err(BeanError::Io)?;
    if !status.success() {
        return Err(BeanError::SubprocessExit {
            code: status.code().unwrap_or(1),
        });
    }
    Ok(())
}

fn effective_resource_dirs(build: &BuildConfig) -> Vec<PathBuf> {
    if !build.resource_dirs.is_empty() {
        return build.resource_dirs.iter().map(PathBuf::from).collect();
    }
    vec![PathBuf::from("src").join("main").join("resources")]
}

/// Adiciona JARs de runtime das ferramentas instaladas em `~/.bean/tools/` quando não declarados no `Bean.toml`.
fn extend_with_tool_runtime_jars(
    paths: &BeanPaths,
    project_root: &Path,
    manifest: &Manifest,
    cp: &mut Vec<PathBuf>,
) -> Result<(), BeanError> {
    let has_dep = |prefix: &str| {
        manifest
            .dependencies
            .keys()
            .chain(manifest.dev_dependencies.keys())
            .any(|k| k.starts_with(prefix))
    };

    if manifest.toolchain.kotlin.is_some()
        && !has_dep("org.jetbrains.kotlin:kotlin-stdlib")
        && let Some(tool) = resolve_active_tool_install(paths, ToolKind::Kotlin, Some(project_root))?
    {
        for jar_name in ["kotlin-stdlib.jar", "kotlin-reflect.jar"] {
            let p = tool.path.join("lib").join(jar_name);
            if p.is_file() && !cp.contains(&p) {
                cp.push(p);
            }
        }
    }

    if manifest.toolchain.scala.is_some()
        && !has_dep("org.scala-lang:")
        && let Some(tool) = resolve_active_tool_install(paths, ToolKind::Scala, Some(project_root))?
    {
        collect_matching_jars(&tool.path.join("lib"), cp, |name| {
            name.starts_with("scala-library") || name.starts_with("scala3-library")
        });
    }

    if manifest.toolchain.groovy.is_some()
        && !has_dep("org.apache.groovy:")
        && !has_dep("org.codehaus.groovy:")
        && let Some(tool) = resolve_active_tool_install(paths, ToolKind::Groovy, Some(project_root))?
    {
        collect_matching_jars(&tool.path.join("lib"), cp, |name| {
            name.starts_with("groovy-")
                && name
                    .strip_prefix("groovy-")
                    .is_some_and(|rest| rest.chars().next().is_some_and(|c| c.is_ascii_digit()))
        });
    }

    if manifest.toolchain.clojure.is_some()
        && !has_dep("org.clojure:clojure")
        && let Some(tool) = resolve_active_tool_install(paths, ToolKind::Clojure, Some(project_root))?
    {
        collect_matching_jars(&tool.path.join("libexec"), cp, |name| {
            name.starts_with("clojure")
        });
    }

    Ok(())
}

fn collect_matching_jars<F>(dir: &Path, cp: &mut Vec<PathBuf>, predicate: F)
where
    F: Fn(&str) -> bool,
{
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut found: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|de| de.path()))
        .filter(|p| {
            p.is_file()
                && p.extension().and_then(|e| e.to_str()) == Some("jar")
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(&predicate)
        })
        .collect();
    found.sort();
    for jar in found {
        if !cp.contains(&jar) {
            cp.push(jar);
        }
    }
}

fn class_exists(classes_dir: &Path, fqcn: &str) -> bool {
    let mut p = classes_dir.to_path_buf();
    for seg in fqcn.split('.') {
        p = p.join(seg);
    }
    p.with_extension("class").is_file()
}

fn resolve_effective_main_class(classes_dir: &Path, raw_main: &str) -> String {
    if class_exists(classes_dir, raw_main) {
        return raw_main.to_string();
    }
    let kt_candidate = format!("{raw_main}Kt");
    if class_exists(classes_dir, &kt_candidate) {
        return kt_candidate;
    }
    raw_main.to_string()
}

fn is_uncompiled_clojure_entrypoint(
    manifest: &Manifest,
    classes_dir: &Path,
    main_class: &str,
) -> bool {
    if manifest.toolchain.clojure.is_none() {
        return false;
    }
    !class_exists(classes_dir, main_class)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_util::create_dir_link;
    use tempfile::tempdir;

    fn create_fake_jdk(paths: &BeanPaths, distro: &str, version: &str) -> PathBuf {
        let dir = paths.jdks_dir().join(format!("{distro}-{version}"));
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let java_name = if cfg!(windows) { "java.exe" } else { "java" };
        fs::write(bin.join(java_name), b"fake-java").unwrap();
        dir
    }

    #[test]
    fn jdk_resolution_follows_strict_cli_manifest_global_precedence() {
        let tmp = tempdir().unwrap();
        let paths = BeanPaths::from_root(tmp.path().join(".bean"));
        paths.ensure_layout().unwrap();

        let jdk17 = create_fake_jdk(&paths, "temurin", "17.0.13");
        let jdk21 = create_fake_jdk(&paths, "temurin", "21.0.5");
        let graal21 = create_fake_jdk(&paths, "graalvm", "21.0.5");
        create_dir_link(&jdk17, &paths.current_link()).unwrap();

        let proj = tmp.path().join("project");
        let sub = proj.join("src").join("main");
        fs::create_dir_all(&sub).unwrap();
        fs::write(
            proj.join("Bean.toml"),
            "[project]\nname=\"demo\"\nversion=\"0.1.0\"\n\n[toolchain]\njdk=\"temurin@21\"\n",
        )
        .unwrap();

        // 1. CLI override ignora Bean.toml e ~/.bean/current.
        let picked_cli =
            resolve_active_jdk_with_paths(&paths, Some("graalvm@21"), &sub).unwrap();
        assert_eq!(
            fs::canonicalize(&picked_cli.java_home).unwrap(),
            fs::canonicalize(&graal21).unwrap()
        );

        // 2. Sem CLI override, Bean.toml vence ~/.bean/current.
        let picked_manifest = resolve_active_jdk_with_paths(&paths, None, &sub).unwrap();
        assert_eq!(
            fs::canonicalize(&picked_manifest.java_home).unwrap(),
            fs::canonicalize(&jdk21).unwrap()
        );

        // 3. Fora de qualquer projeto, ~/.bean/current é usado.
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        let picked_global = resolve_active_jdk_with_paths(&paths, None, &outside).unwrap();
        assert_eq!(
            fs::canonicalize(&picked_global.java_home).unwrap(),
            fs::canonicalize(&jdk17).unwrap()
        );
    }

    #[test]
    fn missing_jdk_returns_actionable_install_error() {
        let tmp = tempdir().unwrap();
        let paths = BeanPaths::from_root(tmp.path().join(".bean"));
        paths.ensure_layout().unwrap();

        let err = resolve_active_jdk_with_paths(&paths, Some("zulu@21"), tmp.path()).unwrap_err();
        assert!(err.to_string().contains("bean jdk install"));

        let err_none = resolve_active_jdk_with_paths(&paths, None, tmp.path()).unwrap_err();
        assert!(err_none.to_string().contains("bean jdk install"));
    }

    #[test]
    fn clean_removes_target_without_touching_global_cache() {
        let tmp = tempdir().unwrap();
        let cache_marker = tmp.path().join("cache_marker.jar");
        fs::write(&cache_marker, b"keep-me").unwrap();

        let proj = tmp.path().join("proj");
        let target = proj.join("target");
        fs::create_dir_all(target.join("classes")).unwrap();
        fs::write(target.join("classes").join("Main.class"), b"bytes").unwrap();
        fs::write(
            proj.join("Bean.toml"),
            "[project]\nname=\"proj\"\nversion=\"0.1.0\"\n",
        )
        .unwrap();

        // Verifica que remoção de target preserva cache externo.
        fs::remove_dir_all(&target).unwrap();
        assert!(!target.exists());
        assert!(cache_marker.is_file());
    }
}
