use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::Command;

use crate::builder::compiler::{join_cp, prepare_args_with_limit, resolve_jdk_binary};
use crate::config::BeanPaths;
use crate::deps::cache::MavenCacheClient;
use crate::deps::coord::MavenCoord;
use crate::deps::lockfile::Lockfile;
use crate::error::BeanError;
use crate::jdk::storage::InstalledJdk;
use crate::project::Manifest;

const DEFAULT_JUNIT_PLATFORM_VERSION: &str = "1.11.3";

#[cfg(windows)]
const SAFE_TEST_CLI_LIMIT: usize = 6000;
#[cfg(not(windows))]
const SAFE_TEST_CLI_LIMIT: usize = 65536;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestFramework {
    JUnit5 { console_launcher_jar: Option<PathBuf> },
    ClojureTest,
}

/// Detecta e executa a suíte de testes (`JUnit 5` ou `clojure.test`).
#[allow(clippy::too_many_arguments)]
pub async fn run_test_framework(
    paths: &BeanPaths,
    project_root: &Path,
    manifest: &Manifest,
    jdk: &InstalledJdk,
    main_classes_dir: &Path,
    test_classes_dir: &Path,
    tmp_dir: &Path,
    dev_classpath: &[PathBuf],
    test_dirs: &[PathBuf],
    filter: Option<&str>,
) -> Result<(), BeanError> {
    let lock_path = project_root.join("Bean.lock");
    let lockfile = if lock_path.is_file() {
        Some(Lockfile::from_file(&lock_path)?)
    } else {
        None
    };

    let framework = detect_test_framework(
        paths,
        project_root,
        manifest,
        lockfile.as_ref(),
        dev_classpath,
        test_dirs,
    )
    .await?;

    match framework {
        TestFramework::JUnit5 {
            console_launcher_jar,
        } => {
            execute_junit5(
                project_root,
                manifest,
                jdk,
                main_classes_dir,
                test_classes_dir,
                tmp_dir,
                dev_classpath,
                console_launcher_jar.as_deref(),
                filter,
            )
            .await
        }
        TestFramework::ClojureTest => {
            execute_clojure_test(
                project_root,
                manifest,
                jdk,
                main_classes_dir,
                test_classes_dir,
                dev_classpath,
                test_dirs,
                filter,
            )
            .await
        }
    }
}

async fn detect_test_framework(
    paths: &BeanPaths,
    project_root: &Path,
    manifest: &Manifest,
    lockfile: Option<&Lockfile>,
    dev_classpath: &[PathBuf],
    test_dirs: &[PathBuf],
) -> Result<TestFramework, BeanError> {
    let has_clojure_tests = manifest.toolchain.clojure.is_some()
        || !collect_clojure_test_namespaces(project_root, test_dirs)?.is_empty();

    let has_junit_in_lock = lockfile.is_some_and(|lf| {
        lf.package.iter().any(|p| {
            p.group.starts_with("org.junit")
                && (p.artifact.contains("junit-jupiter") || p.artifact.contains("junit-platform"))
        })
    });
    let has_junit_in_manifest = manifest
        .dev_dependencies
        .keys()
        .chain(manifest.dependencies.keys())
        .any(|k| k.starts_with("org.junit.jupiter:") || k.starts_with("org.junit.platform:"));

    if has_junit_in_lock || has_junit_in_manifest {
        let already_present = dev_classpath.iter().any(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("junit-platform-console-standalone"))
        });
        if already_present {
            return Ok(TestFramework::JUnit5 {
                console_launcher_jar: None,
            });
        }

        // Baixa automaticamente o ConsoleLauncher compatível para ~/.bean/cache/jars/ se necessário.
        let platform_ver = infer_junit_platform_version(lockfile, manifest);
        let launcher_coord = MavenCoord::new(
            "org.junit.platform",
            "junit-platform-console-standalone",
            platform_ver,
        );
        let extra_repos: Vec<String> = manifest.repositories.values().cloned().collect();
        let client = MavenCacheClient::new(paths.clone(), &extra_repos)?;
        let (launcher_path, _sha) = client
            .ensure_jar_cached(&launcher_coord, None, None, None)
            .await?;

        return Ok(TestFramework::JUnit5 {
            console_launcher_jar: Some(launcher_path),
        });
    }

    if has_clojure_tests {
        return Ok(TestFramework::ClojureTest);
    }

    Err(BeanError::NoTestFrameworkDetected)
}

#[allow(clippy::too_many_arguments)]
async fn execute_junit5(
    project_root: &Path,
    manifest: &Manifest,
    jdk: &InstalledJdk,
    main_classes_dir: &Path,
    test_classes_dir: &Path,
    tmp_dir: &Path,
    dev_classpath: &[PathBuf],
    console_launcher_jar: Option<&Path>,
    filter: Option<&str>,
) -> Result<(), BeanError> {
    let java = resolve_jdk_binary(&jdk.java_home, "java");

    let mut scan_cp_entries = Vec::new();
    if test_classes_dir.is_dir() {
        scan_cp_entries.push(test_classes_dir.to_path_buf());
    }
    if main_classes_dir.is_dir() {
        scan_cp_entries.push(main_classes_dir.to_path_buf());
    }
    scan_cp_entries.extend(dev_classpath.iter().cloned());

    let mut jvm_cp_entries = scan_cp_entries.clone();
    if let Some(launcher) = console_launcher_jar {
        jvm_cp_entries.push(launcher.to_path_buf());
    }

    let mut args: Vec<OsString> = Vec::new();
    if let Some(build) = &manifest.build {
        for arg in &build.jvm_args {
            args.push(OsString::from(arg));
        }
    }
    args.push(OsString::from("-cp"));
    args.push(join_cp(&jvm_cp_entries)?);
    args.push(OsString::from(
        "org.junit.platform.console.ConsoleLauncher",
    ));
    args.push(OsString::from("--class-path"));
    args.push(join_cp(&scan_cp_entries)?);
    args.push(OsString::from("--scan-class-path"));

    if let Some(pattern) = filter.filter(|s| !s.trim().is_empty()) {
        args.push(OsString::from("--include-classname"));
        args.push(OsString::from(normalize_junit_filter(pattern)));
    }

    let final_args = prepare_args_with_limit("junit", &args, tmp_dir, SAFE_TEST_CLI_LIMIT)?;

    let status = Command::new(&java)
        .current_dir(project_root)
        .env("JAVA_HOME", &jdk.java_home)
        .args(&final_args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .await
        .map_err(BeanError::Io)?;

    if !status.success() {
        return Err(BeanError::SubprocessExit {
            code: status.code().unwrap_or(1),
        });
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn execute_clojure_test(
    project_root: &Path,
    manifest: &Manifest,
    jdk: &InstalledJdk,
    main_classes_dir: &Path,
    test_classes_dir: &Path,
    dev_classpath: &[PathBuf],
    test_dirs: &[PathBuf],
    filter: Option<&str>,
) -> Result<(), BeanError> {
    let java = resolve_jdk_binary(&jdk.java_home, "java");

    let mut cp_entries = Vec::new();
    if test_classes_dir.is_dir() {
        cp_entries.push(test_classes_dir.to_path_buf());
    }
    if main_classes_dir.is_dir() {
        cp_entries.push(main_classes_dir.to_path_buf());
    }
    cp_entries.extend(dev_classpath.iter().cloned());

    let namespaces = collect_clojure_test_namespaces(project_root, test_dirs)?;
    let req_list = namespaces
        .iter()
        .map(|ns| format!("'{ns}"))
        .collect::<Vec<_>>()
        .join(" ");

    let run_expr = if let Some(pat) = filter.filter(|s| !s.trim().is_empty()) {
        let escaped = pat.replace('\\', "\\\\").replace('"', "\\\"");
        format!(
            "(require 'clojure.test {req_list}) (let [r (clojure.test/run-all-tests (re-pattern \"{escaped}\"))] (System/exit (if (and (zero? (:fail r 0)) (zero? (:error r 0))) 0 1)))"
        )
    } else {
        format!(
            "(require 'clojure.test {req_list}) (let [r (clojure.test/run-all-tests)] (System/exit (if (and (zero? (:fail r 0)) (zero? (:error r 0))) 0 1)))"
        )
    };

    let mut cmd = Command::new(&java);
    cmd.current_dir(project_root)
        .env("JAVA_HOME", &jdk.java_home);
    if let Some(build) = &manifest.build {
        for arg in &build.jvm_args {
            cmd.arg(arg);
        }
    }
    cmd.arg("-cp")
        .arg(join_cp(&cp_entries)?)
        .arg("clojure.main")
        .arg("-e")
        .arg(run_expr)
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

fn infer_junit_platform_version(lockfile: Option<&Lockfile>, manifest: &Manifest) -> String {
    if let Some(lf) = lockfile {
        if let Some(pkg) = lf.package.iter().find(|p| {
            p.group == "org.junit.platform" && p.artifact == "junit-platform-commons"
        }) {
            return pkg.version.clone();
        }
        if let Some(pkg) = lf.package.iter().find(|p| {
            p.group == "org.junit.jupiter" && p.artifact.starts_with("junit-jupiter")
        }) && let Some(mapped) = map_jupiter_to_platform_version(&pkg.version)
        {
            return mapped;
        }
    }

    if let Some(spec) = manifest
        .dev_dependencies
        .get("org.junit.jupiter:junit-jupiter")
        .or_else(|| manifest.dependencies.get("org.junit.jupiter:junit-jupiter"))
        && let Some(mapped) = map_jupiter_to_platform_version(spec.version())
    {
        return mapped;
    }

    DEFAULT_JUNIT_PLATFORM_VERSION.to_string()
}

fn map_jupiter_to_platform_version(jupiter_ver: &str) -> Option<String> {
    let rest = jupiter_ver.strip_prefix("5.")?;
    Some(format!("1.{rest}"))
}

fn normalize_junit_filter(pattern: &str) -> String {
    let p = pattern.trim();
    if p.starts_with('^') || p.ends_with('$') || p.contains(".*") {
        p.to_string()
    } else {
        format!(".*{p}.*")
    }
}

fn collect_clojure_test_namespaces(
    project_root: &Path,
    test_dirs: &[PathBuf],
) -> Result<Vec<String>, BeanError> {
    let mut namespaces = Vec::new();
    for dir in test_dirs {
        let abs = if dir.is_absolute() {
            dir.clone()
        } else {
            project_root.join(dir)
        };
        if !abs.is_dir() {
            continue;
        }
        collect_clj_ns_recursive(&abs, &abs, &mut namespaces)?;
    }
    namespaces.sort();
    namespaces.dedup();
    Ok(namespaces)
}

fn collect_clj_ns_recursive(
    root: &Path,
    current: &Path,
    out: &mut Vec<String>,
) -> Result<(), BeanError> {
    let mut entries: Vec<PathBuf> = fs::read_dir(current)
        .map_err(BeanError::Io)?
        .filter_map(|e| e.ok().map(|de| de.path()))
        .collect();
    entries.sort();

    for path in entries {
        if path.is_dir() {
            collect_clj_ns_recursive(root, &path, out)?;
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e == "clj" || e == "cljc")
        {
            let rel = path.strip_prefix(root).unwrap_or(&path);
            let stem_parts: Vec<String> = rel
                .with_extension("")
                .components()
                .map(|c| c.as_os_str().to_string_lossy().replace('_', "-"))
                .collect();
            if !stem_parts.is_empty() {
                out.push(stem_parts.join("."));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_jupiter_version_and_normalizes_filter() {
        assert_eq!(
            map_jupiter_to_platform_version("5.11.3").as_deref(),
            Some("1.11.3")
        );
        assert_eq!(normalize_junit_filter("MainTest"), ".*MainTest.*");
        assert_eq!(normalize_junit_filter("^com\\.ex\\..*$"), "^com\\.ex\\..*$");
    }
}
