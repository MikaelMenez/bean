use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::process::Command;

use crate::builder::state::{TrackedResource, TrackedSource};
use crate::config::BeanPaths;
use crate::error::BeanError;
use crate::jdk::storage::InstalledJdk;
use crate::project::Manifest;
use crate::tools::resolve_tool_binary_with_paths;
use crate::tools::spec::ToolKind;

static ARGFILE_SEQ: AtomicU64 = AtomicU64::new(0);

#[cfg(windows)]
const SAFE_CLI_LEN_LIMIT: usize = 6000;
#[cfg(not(windows))]
const SAFE_CLI_LEN_LIMIT: usize = 65536;

/// Executa o pipeline poliglota de compilação e cópia de recursos em `output_dir`.
#[allow(clippy::too_many_arguments)]
pub async fn compile_pipeline(
    paths: &BeanPaths,
    project_root: &Path,
    output_dir: &Path,
    tmp_dir: &Path,
    jdk: &InstalledJdk,
    manifest: &Manifest,
    base_classpath: &[PathBuf],
    sources_to_compile: &[TrackedSource],
    all_sources: &[TrackedSource],
    resources_to_copy: &[TrackedResource],
    compiler_args: &[String],
) -> Result<(), BeanError> {
    fs::create_dir_all(output_dir).map_err(BeanError::Io)?;
    fs::create_dir_all(tmp_dir).map_err(BeanError::Io)?;

    copy_resources(output_dir, resources_to_copy)?;

    let kt_files = filter_by_ext(sources_to_compile, &["kt"]);
    let scala_files = filter_by_ext(sources_to_compile, &["scala"]);
    let groovy_files = filter_by_ext(sources_to_compile, &["groovy"]);
    let java_files = filter_by_ext(sources_to_compile, &["java"]);
    let clj_sources = filter_sources_by_ext(sources_to_compile, &["clj", "cljc"]);

    let all_java_files = filter_by_ext(all_sources, &["java"]);

    let cp_with_output = {
        let mut entries = Vec::with_capacity(base_classpath.len() + 1);
        entries.push(output_dir.to_path_buf());
        entries.extend(base_classpath.iter().cloned());
        entries
    };

    // 1. Kotlin (`kotlinc`): recebe `.kt` + `.java` para visibilidade mútua de tipos.
    if !kt_files.is_empty() {
        let kotlinc = resolve_tool_binary_with_paths(
            paths,
            ToolKind::Kotlin,
            Some(project_root),
            env::consts::OS,
        )?;
        let mut args: Vec<OsString> = vec![
            OsString::from("-d"),
            output_dir.as_os_str().to_os_string(),
        ];
        if let Some(target) = kotlin_jvm_target(&jdk.version) {
            args.push(OsString::from("-jvm-target"));
            args.push(OsString::from(target));
        }
        if !cp_with_output.is_empty() {
            args.push(OsString::from("-cp"));
            args.push(join_cp(&cp_with_output)?);
        }
        for f in &kt_files {
            args.push(f.as_os_str().to_os_string());
        }
        for f in &all_java_files {
            args.push(f.as_os_str().to_os_string());
        }
        run_compiler_command("kotlinc", &kotlinc, &args, tmp_dir, &jdk.java_home, project_root)
            .await?;
    }

    // 2. Scala (`scalac`)
    if !scala_files.is_empty() {
        let scalac = resolve_tool_binary_with_paths(
            paths,
            ToolKind::Scala,
            Some(project_root),
            env::consts::OS,
        )?;
        let mut args: Vec<OsString> = vec![
            OsString::from("-d"),
            output_dir.as_os_str().to_os_string(),
            OsString::from("-cp"),
            join_cp(&cp_with_output)?,
        ];
        for f in &scala_files {
            args.push(f.as_os_str().to_os_string());
        }
        run_compiler_command("scalac", &scalac, &args, tmp_dir, &jdk.java_home, project_root)
            .await?;
    }

    // 3. Groovy (`groovyc`)
    if !groovy_files.is_empty() {
        let groovyc = resolve_tool_binary_with_paths(
            paths,
            ToolKind::Groovy,
            Some(project_root),
            env::consts::OS,
        )?;
        let mut args: Vec<OsString> = vec![
            OsString::from("-d"),
            output_dir.as_os_str().to_os_string(),
            OsString::from("-cp"),
            join_cp(&cp_with_output)?,
        ];
        for f in &groovy_files {
            args.push(f.as_os_str().to_os_string());
        }
        run_compiler_command(
            "groovyc",
            &groovyc,
            &args,
            tmp_dir,
            &jdk.java_home,
            project_root,
        )
        .await?;
    }

    // 4. Java (`javac`)
    if !java_files.is_empty() {
        let javac = resolve_jdk_binary(&jdk.java_home, "javac");
        let mut args: Vec<OsString> = Vec::new();
        for flag in compiler_args {
            if flag != "--aot" {
                args.push(OsString::from(flag));
            }
        }
        args.push(OsString::from("-d"));
        args.push(output_dir.as_os_str().to_os_string());
        args.push(OsString::from("-cp"));
        args.push(join_cp(&cp_with_output)?);
        for f in &java_files {
            args.push(f.as_os_str().to_os_string());
        }
        run_compiler_command("javac", &javac, &args, tmp_dir, &jdk.java_home, project_root)
            .await?;
    }

    // 5. Clojure (`.clj` / `.cljc`): copia fontes para `output_dir` e executa AOT se `--aot` estiver em `compiler_args`.
    if !clj_sources.is_empty() {
        for src in &clj_sources {
            let dest = output_dir.join(&src.rel_inside_root);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(BeanError::Io)?;
            }
            fs::copy(&src.abs_path, &dest).map_err(BeanError::Io)?;
        }

        if compiler_args.iter().any(|a| a == "--aot")
            && let Some(main_ns) = manifest
                .project
                .as_ref()
                .and_then(|p| p.main_class.as_deref())
        {
            run_clojure_aot(jdk, output_dir, &cp_with_output, main_ns, project_root).await?;
        }
    }

    Ok(())
}

async fn run_clojure_aot(
    jdk: &InstalledJdk,
    output_dir: &Path,
    cp: &[PathBuf],
    main_ns: &str,
    project_root: &Path,
) -> Result<(), BeanError> {
    let java = resolve_jdk_binary(&jdk.java_home, "java");
    let compile_path_prop = format!("-Dclojure.compile.path={}", output_dir.display());
    let expr = format!("(compile '{main_ns})");

    let status = Command::new(&java)
        .current_dir(project_root)
        .env("JAVA_HOME", &jdk.java_home)
        .arg(compile_path_prop)
        .arg("-cp")
        .arg(join_cp(cp)?)
        .arg("clojure.main")
        .arg("-e")
        .arg(expr)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .await
        .map_err(BeanError::Io)?;

    if !status.success() {
        return Err(BeanError::CompilationFailed {
            compiler: "clojure (AOT)".to_string(),
            code: status.code().unwrap_or(1),
        });
    }
    Ok(())
}

pub fn resolve_jdk_binary(java_home: &Path, tool: &str) -> PathBuf {
    let filename = if cfg!(windows) {
        format!("{tool}.exe")
    } else {
        tool.to_string()
    };
    java_home.join("bin").join(filename)
}

pub fn join_cp(entries: &[PathBuf]) -> Result<OsString, BeanError> {
    env::join_paths(entries).map_err(BeanError::JoinPaths)
}

fn copy_resources(output_dir: &Path, resources: &[TrackedResource]) -> Result<(), BeanError> {
    for res in resources {
        let dest = output_dir.join(&res.rel_inside_root);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(BeanError::Io)?;
        }
        fs::copy(&res.abs_path, &dest).map_err(BeanError::Io)?;
    }
    Ok(())
}

fn filter_by_ext(sources: &[TrackedSource], exts: &[&str]) -> Vec<PathBuf> {
    sources
        .iter()
        .filter(|s| {
            s.abs_path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| exts.iter().any(|x| x.eq_ignore_ascii_case(e)))
        })
        .map(|s| s.abs_path.clone())
        .collect()
}

fn filter_sources_by_ext(sources: &[TrackedSource], exts: &[&str]) -> Vec<TrackedSource> {
    sources
        .iter()
        .filter(|s| {
            s.abs_path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| exts.iter().any(|x| x.eq_ignore_ascii_case(e)))
        })
        .cloned()
        .collect()
}

async fn run_compiler_command(
    compiler_label: &str,
    binary: &Path,
    args: &[OsString],
    tmp_dir: &Path,
    java_home: &Path,
    project_root: &Path,
) -> Result<(), BeanError> {
    let final_args = prepare_args_with_limit(
        compiler_label,
        args,
        tmp_dir,
        SAFE_CLI_LEN_LIMIT,
    )?;

    let mut cmd = Command::new(binary);
    cmd.current_dir(project_root)
        .env("JAVA_HOME", java_home)
        .args(&final_args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    let status = cmd.status().await.map_err(BeanError::Io)?;
    if !status.success() {
        return Err(BeanError::CompilationFailed {
            compiler: compiler_label.to_string(),
            code: status.code().unwrap_or(1),
        });
    }
    Ok(())
}

/// Se a linha de comando exceder `max_chars`, grava um `@argfile` em `tmp_dir` e retorna `[@<arquivo>]`.
pub fn prepare_args_with_limit(
    tool_name: &str,
    args: &[OsString],
    tmp_dir: &Path,
    max_chars: usize,
) -> Result<Vec<OsString>, BeanError> {
    let estimated_len: usize = args.iter().map(|a| a.len() + 3).sum();
    if estimated_len <= max_chars {
        return Ok(args.to_vec());
    }

    fs::create_dir_all(tmp_dir).map_err(BeanError::Io)?;
    let seq = ARGFILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let argfile_name = if seq == 0 {
        format!("{tool_name}.args")
    } else {
        format!("{tool_name}.{seq}.args")
    };
    let argfile_path = tmp_dir.join(argfile_name);

    let mut content = String::new();
    for arg in args {
        let s = arg.to_string_lossy();
        content.push_str(&format_argfile_token(&s));
        content.push('\n');
    }
    fs::write(&argfile_path, content.as_bytes()).map_err(BeanError::Io)?;

    Ok(vec![OsString::from(format!("@{}", argfile_path.display()))])
}

fn format_argfile_token(raw: &str) -> String {
    // Em argfiles JVM, barras invertidas são tratadas como escape; `/` funciona em Windows/Unix.
    let normalized = raw.replace('\\', "/");
    let needs_quote = normalized.is_empty()
        || normalized
            .chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '\'' || c == '#');
    if !needs_quote {
        return normalized;
    }
    let escaped = normalized.replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn kotlin_jvm_target(jdk_version: &str) -> Option<String> {
    let trimmed = jdk_version.trim();
    if trimmed.is_empty() {
        return None;
    }
    let major = if let Some(rest) = trimmed.strip_prefix("1.") {
        rest.split(|c: char| !c.is_ascii_digit()).next()?
    } else {
        trimmed.split(|c: char| !c.is_ascii_digit()).next()?
    };
    let num: u32 = major.parse().ok()?;
    if num <= 8 {
        Some("1.8".to_string())
    } else {
        Some(num.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn generates_argfile_when_command_exceeds_limit() {
        let tmp = tempdir().unwrap();
        let args = vec![
            OsString::from("-d"),
            OsString::from("target/classes"),
            OsString::from("src/main/java/My File.java"),
        ];

        let direct = prepare_args_with_limit("javac", &args, tmp.path(), 1000).unwrap();
        assert_eq!(direct, args);

        let wrapped = prepare_args_with_limit("javac", &args, tmp.path(), 10).unwrap();
        assert_eq!(wrapped.len(), 1);
        let token = wrapped[0].to_string_lossy();
        assert!(token.starts_with('@'));
        let file_path = PathBuf::from(&token[1..]);
        let content = fs::read_to_string(file_path).unwrap();
        assert!(content.contains("-d\ntarget/classes\n\"src/main/java/My File.java\""));
    }
}
