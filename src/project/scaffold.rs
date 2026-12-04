use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::cli::{ProjectLang, ScaffoldOptions};
use crate::config::BeanPaths;
use crate::error::BeanError;
use crate::jdk::spec::JdkSpec;
use crate::jdk::storage::get_current_global_jdk;
use crate::project::manifest::{
    BuildConfig, DependencySpec, Manifest, ProjectConfig, ToolchainConfig,
};
use crate::tools::spec::ToolKind;
use crate::tools::storage::get_current_tool_version;

const TMPL_BEAN_TOML: &str = include_str!("templates/bean_toml.tmpl");
const TMPL_GITIGNORE: &str = include_str!("templates/gitignore.tmpl");

const TMPL_JAVA_MAIN: &str = include_str!("templates/java_main.tmpl");
const TMPL_JAVA_LIB: &str = include_str!("templates/java_lib.tmpl");
const TMPL_JAVA_TEST: &str = include_str!("templates/java_test.tmpl");

const TMPL_KOTLIN_MAIN: &str = include_str!("templates/kotlin_main.tmpl");
const TMPL_KOTLIN_LIB: &str = include_str!("templates/kotlin_lib.tmpl");
const TMPL_KOTLIN_TEST: &str = include_str!("templates/kotlin_test.tmpl");

const TMPL_SCALA_MAIN: &str = include_str!("templates/scala_main.tmpl");
const TMPL_SCALA_LIB: &str = include_str!("templates/scala_lib.tmpl");
const TMPL_SCALA_TEST: &str = include_str!("templates/scala_test.tmpl");

const TMPL_CLOJURE_CORE: &str = include_str!("templates/clojure_core.tmpl");
const TMPL_CLOJURE_LIB: &str = include_str!("templates/clojure_lib.tmpl");
const TMPL_CLOJURE_TEST: &str = include_str!("templates/clojure_test.tmpl");

const TMPL_GROOVY_MAIN: &str = include_str!("templates/groovy_main.tmpl");
const TMPL_GROOVY_LIB: &str = include_str!("templates/groovy_lib.tmpl");
const TMPL_GROOVY_TEST: &str = include_str!("templates/groovy_test.tmpl");

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Resultado da criação/inicialização de um projeto.
#[derive(Debug)]
pub struct ScaffoldResult {
    pub root: PathBuf,
    pub detected_existing: bool,
    pub lang: ProjectLang,
}

/// Cria um novo projeto em `<base_dir>/<name>`.
pub fn create_new_project(
    base_dir: &Path,
    name: &str,
    options: &ScaffoldOptions,
    paths: &BeanPaths,
) -> Result<ScaffoldResult, BeanError> {
    let clean_name = validate_project_name(name)?;
    let target_dir = base_dir.join(&clean_name);

    if target_dir.exists() && !options.force {
        return Err(BeanError::DirectoryAlreadyExists(target_dir));
    }

    fs::create_dir_all(&target_dir).map_err(BeanError::Io)?;
    generate_full_scaffold(&target_dir, &clean_name, options, paths)?;

    Ok(ScaffoldResult {
        root: target_dir,
        detected_existing: false,
        lang: options.lang,
    })
}

/// Inicializa um projeto Bean no diretório existente `target_dir`.
pub fn init_existing_project(
    target_dir: &Path,
    options: &ScaffoldOptions,
    paths: &BeanPaths,
) -> Result<ScaffoldResult, BeanError> {
    let manifest_path = target_dir.join("Bean.toml");
    if manifest_path.exists() && !options.force {
        return Err(BeanError::ManifestAlreadyExists(manifest_path));
    }

    let raw_name = target_dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("app");
    let clean_name = validate_project_name(raw_name)?;

    let detected = scan_existing_sources(target_dir);
    if detected.has_sources() {
        init_around_existing_sources(target_dir, &clean_name, options, paths, &detected)?;
        return Ok(ScaffoldResult {
            root: target_dir.to_path_buf(),
            detected_existing: true,
            lang: detected.primary_lang(options.lang),
        });
    }

    generate_full_scaffold(target_dir, &clean_name, options, paths)?;
    Ok(ScaffoldResult {
        root: target_dir.to_path_buf(),
        detected_existing: false,
        lang: options.lang,
    })
}

fn generate_full_scaffold(
    root: &Path,
    project_name: &str,
    options: &ScaffoldOptions,
    paths: &BeanPaths,
) -> Result<(), BeanError> {
    let group_segments = parse_group_segments(&options.group)?;
    let group_dot = group_segments.join(".");
    let pkg_segment = to_jvm_identifier(project_name);

    let mut pkg_segments = group_segments.clone();
    pkg_segments.push(pkg_segment.clone());
    let base_package = pkg_segments.join(".");

    let jdk_spec = resolve_jdk_spec(options.jdk.as_deref(), paths)?;
    let tool_version = resolve_lang_tool_version(options.lang, paths);

    let (main_class_line, main_class_opt) = if options.lib {
        (String::new(), None)
    } else {
        let mc = match options.lang {
            ProjectLang::Clojure => {
                let ns = format!("{}.{}", group_segments.join("."), to_clojure_ns_segment(project_name));
                format!("{ns}.core")
            }
            _ => format!("{base_package}.Main"),
        };
        (format!("main_class = \"{mc}\"\n"), Some(mc))
    };

    let tool_line = match (options.lang, tool_version) {
        (ProjectLang::Kotlin, Some(v)) => format!("kotlin = \"{v}\"\n"),
        (ProjectLang::Scala, Some(v)) => format!("scala = \"{v}\"\n"),
        (ProjectLang::Clojure, Some(v)) => format!("clojure = \"{v}\"\n"),
        (ProjectLang::Groovy, Some(v)) => format!("groovy = \"{v}\"\n"),
        _ => String::new(),
    };

    let dev_deps_block = match options.lang {
        ProjectLang::Clojure => String::new(),
        _ => "\n[dev-dependencies]\n\"org.junit.jupiter:junit-jupiter\" = \"5.11.3\"\n".to_string(),
    };

    let _ = main_class_opt;
    let bean_toml = render_template(
        TMPL_BEAN_TOML,
        &[
            ("name", project_name),
            ("group", &group_dot),
            ("main_class_line", &main_class_line),
            ("jdk", &jdk_spec),
            ("tool_line", &tool_line),
            ("dev_deps_block", &dev_deps_block),
        ],
    );

    let manifest_path = root.join("Bean.toml");
    // Garante que o template embutido renderizado obedeça ao esquema estrito de `Manifest`.
    Manifest::from_str_with_path(&bean_toml, &manifest_path)?;
    write_utf8_lf(&manifest_path, &bean_toml)?;

    if !options.no_git {
        let gitignore_path = root.join(".gitignore");
        if !gitignore_path.exists() || options.force {
            write_utf8_lf(&gitignore_path, TMPL_GITIGNORE)?;
        }
    }

    let resources_dir = root.join("src").join("main").join("resources");
    fs::create_dir_all(&resources_dir).map_err(BeanError::Io)?;
    write_utf8_lf(&resources_dir.join(".gitkeep"), "")?;

    write_language_sources(
        root,
        project_name,
        &group_segments,
        &pkg_segments,
        &base_package,
        options.lang,
        options.lib,
    )?;

    if !options.no_git {
        init_git_repo_if_needed(root);
    }

    Ok(())
}

fn write_language_sources(
    root: &Path,
    project_name: &str,
    group_segments: &[String],
    pkg_segments: &[String],
    base_package: &str,
    lang: ProjectLang,
    is_lib: bool,
) -> Result<(), BeanError> {
    let expected_greeting = if is_lib {
        format!("Hello from {project_name}!")
    } else {
        "Hello, Bean!".to_string()
    };

    if lang == ProjectLang::Clojure {
        let clj_ns = format!(
            "{}.{}",
            group_segments.join("."),
            to_clojure_ns_segment(project_name)
        );
        let main_dir = join_segments(root.join("src").join("main").join("clojure"), pkg_segments);
        let test_dir = join_segments(root.join("test"), pkg_segments);
        fs::create_dir_all(&main_dir).map_err(BeanError::Io)?;
        fs::create_dir_all(&test_dir).map_err(BeanError::Io)?;

        let core_tmpl = if is_lib {
            TMPL_CLOJURE_LIB
        } else {
            TMPL_CLOJURE_CORE
        };
        let core_src = render_template(
            core_tmpl,
            &[("namespace", &clj_ns), ("name", project_name)],
        );
        let test_src = render_template(
            TMPL_CLOJURE_TEST,
            &[
                ("namespace", &clj_ns),
                ("expected_greeting", &expected_greeting),
            ],
        );

        write_utf8_lf(&main_dir.join("core.clj"), &core_src)?;
        write_utf8_lf(&test_dir.join("core_test.clj"), &test_src)?;
        return Ok(());
    }

    let (lang_dir, main_file, lib_file, test_file, tmpl_main, tmpl_lib, tmpl_test) = match lang {
        ProjectLang::Java => (
            "java",
            "Main.java",
            "Library.java",
            if is_lib {
                "LibraryTest.java"
            } else {
                "MainTest.java"
            },
            TMPL_JAVA_MAIN,
            TMPL_JAVA_LIB,
            TMPL_JAVA_TEST,
        ),
        ProjectLang::Kotlin => (
            "kotlin",
            "Main.kt",
            "Library.kt",
            if is_lib {
                "LibraryTest.kt"
            } else {
                "MainTest.kt"
            },
            TMPL_KOTLIN_MAIN,
            TMPL_KOTLIN_LIB,
            TMPL_KOTLIN_TEST,
        ),
        ProjectLang::Scala => (
            "scala",
            "Main.scala",
            "Library.scala",
            if is_lib {
                "LibraryTest.scala"
            } else {
                "MainTest.scala"
            },
            TMPL_SCALA_MAIN,
            TMPL_SCALA_LIB,
            TMPL_SCALA_TEST,
        ),
        ProjectLang::Groovy => (
            "groovy",
            "Main.groovy",
            "Library.groovy",
            if is_lib {
                "LibraryTest.groovy"
            } else {
                "MainTest.groovy"
            },
            TMPL_GROOVY_MAIN,
            TMPL_GROOVY_LIB,
            TMPL_GROOVY_TEST,
        ),
        ProjectLang::Clojure => unreachable!(),
    };

    let main_dir = join_segments(root.join("src").join("main").join(lang_dir), pkg_segments);
    let test_dir = join_segments(root.join("src").join("test").join(lang_dir), pkg_segments);
    fs::create_dir_all(&main_dir).map_err(BeanError::Io)?;
    fs::create_dir_all(&test_dir).map_err(BeanError::Io)?;

    let (src_name, src_tmpl, test_target, call_expr) = if is_lib {
        (lib_file, tmpl_lib, "Library", "Library.greeting()")
    } else {
        let expr = match lang {
            ProjectLang::Kotlin | ProjectLang::Scala => "greeting()",
            _ => "Main.greeting()",
        };
        (main_file, tmpl_main, "Main", expr)
    };

    let main_src = render_template(
        src_tmpl,
        &[("package", base_package), ("name", project_name)],
    );
    let test_src = render_template(
        tmpl_test,
        &[
            ("package", base_package),
            ("test_target", test_target),
            ("expected_greeting", &expected_greeting),
            ("call_expr", call_expr),
        ],
    );

    write_utf8_lf(&main_dir.join(src_name), &main_src)?;
    write_utf8_lf(&test_dir.join(test_file), &test_src)?;
    Ok(())
}

fn init_around_existing_sources(
    root: &Path,
    project_name: &str,
    options: &ScaffoldOptions,
    paths: &BeanPaths,
    detected: &DetectedSources,
) -> Result<(), BeanError> {
    let group_segments = parse_group_segments(&options.group)?;
    let group_dot = group_segments.join(".");
    let jdk_spec = resolve_jdk_spec(options.jdk.as_deref(), paths)?;

    let mut toolchain = ToolchainConfig {
        jdk: Some(jdk_spec),
        ..Default::default()
    };

    if detected.has_kotlin {
        toolchain.kotlin = resolve_lang_tool_version(ProjectLang::Kotlin, paths);
    }
    if detected.has_scala {
        toolchain.scala = resolve_lang_tool_version(ProjectLang::Scala, paths);
    }
    if detected.has_clojure {
        toolchain.clojure = resolve_lang_tool_version(ProjectLang::Clojure, paths);
    }
    if detected.has_groovy {
        toolchain.groovy = resolve_lang_tool_version(ProjectLang::Groovy, paths);
    }

    let build = BuildConfig {
        source_dirs: detected.source_dirs.iter().cloned().collect(),
        test_dirs: detected.test_dirs.iter().cloned().collect(),
        resource_dirs: detected.resource_dirs.iter().cloned().collect(),
        ..Default::default()
    };

    let main_class = if options.lib {
        None
    } else {
        let pkg_seg = to_jvm_identifier(project_name);
        Some(format!("{group_dot}.{pkg_seg}.Main"))
    };

    let mut dev_dependencies = std::collections::BTreeMap::new();
    if detected.has_java || detected.has_kotlin || detected.has_scala || detected.has_groovy {
        dev_dependencies.insert(
            "org.junit.jupiter:junit-jupiter".to_string(),
            DependencySpec::Simple("5.11.3".to_string()),
        );
    }

    let manifest = Manifest {
        project: Some(ProjectConfig {
            name: project_name.to_string(),
            version: "0.1.0".to_string(),
            description: Some("Aplicação JVM gerenciada pelo bean".to_string()),
            group: Some(group_dot),
            main_class,
            license: None,
            authors: vec![],
        }),
        toolchain,
        dependencies: Default::default(),
        dev_dependencies,
        repositories: Default::default(),
        build: if build.is_empty() { None } else { Some(build) },
        scripts: Default::default(),
    };

    manifest.save(&root.join("Bean.toml"))?;

    if !options.no_git {
        let gitignore_path = root.join(".gitignore");
        if !gitignore_path.exists() {
            write_utf8_lf(&gitignore_path, TMPL_GITIGNORE)?;
        }
        init_git_repo_if_needed(root);
    }

    Ok(())
}

#[derive(Debug, Default)]
struct DetectedSources {
    has_java: bool,
    has_kotlin: bool,
    has_scala: bool,
    has_clojure: bool,
    has_groovy: bool,
    source_dirs: BTreeSet<String>,
    test_dirs: BTreeSet<String>,
    resource_dirs: BTreeSet<String>,
}

impl DetectedSources {
    fn has_sources(&self) -> bool {
        self.has_java || self.has_kotlin || self.has_scala || self.has_clojure || self.has_groovy
    }

    fn primary_lang(&self, fallback: ProjectLang) -> ProjectLang {
        if self.has_kotlin && !self.has_java {
            ProjectLang::Kotlin
        } else if self.has_scala && !self.has_java {
            ProjectLang::Scala
        } else if self.has_clojure && !self.has_java {
            ProjectLang::Clojure
        } else if self.has_groovy && !self.has_java {
            ProjectLang::Groovy
        } else if self.has_java {
            ProjectLang::Java
        } else {
            fallback
        }
    }
}

fn scan_existing_sources(root: &Path) -> DetectedSources {
    let mut detected = DetectedSources::default();

    let candidates = [
        ("src/main/java", root.join("src").join("main").join("java"), false),
        ("src/main/kotlin", root.join("src").join("main").join("kotlin"), false),
        ("src/main/scala", root.join("src").join("main").join("scala"), false),
        ("src/main/clojure", root.join("src").join("main").join("clojure"), false),
        ("src/main/groovy", root.join("src").join("main").join("groovy"), false),
        ("src/test/java", root.join("src").join("test").join("java"), true),
        ("src/test/kotlin", root.join("src").join("test").join("kotlin"), true),
        ("src/test/scala", root.join("src").join("test").join("scala"), true),
        ("src/test/groovy", root.join("src").join("test").join("groovy"), true),
        ("test", root.join("test"), true),
    ];

    for (label, dir, is_test) in candidates {
        if dir.is_dir() && scan_dir_for_extensions(&dir, &mut detected) {
            if is_test {
                detected.test_dirs.insert(label.to_string());
            } else {
                detected.source_dirs.insert(label.to_string());
            }
        }
    }

    // Fallback: se existir `src/` com código fora das subpastas padrão.
    if !detected.has_sources() {
        let src_dir = root.join("src");
        if src_dir.is_dir() && scan_dir_for_extensions(&src_dir, &mut detected) {
            detected.source_dirs.insert("src".to_string());
        }
    }

    let res_dir = root.join("src").join("main").join("resources");
    if res_dir.is_dir() {
        detected
            .resource_dirs
            .insert("src/main/resources".to_string());
    }

    detected
}

fn scan_dir_for_extensions(dir: &Path, detected: &mut DetectedSources) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    let mut found_any = false;

    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if scan_dir_for_extensions(&path, detected) {
                found_any = true;
            }
        } else if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            match ext.to_ascii_lowercase().as_str() {
                "java" => {
                    detected.has_java = true;
                    found_any = true;
                }
                "kt" | "kts" => {
                    detected.has_kotlin = true;
                    found_any = true;
                }
                "scala" => {
                    detected.has_scala = true;
                    found_any = true;
                }
                "clj" | "cljc" => {
                    detected.has_clojure = true;
                    found_any = true;
                }
                "groovy" => {
                    detected.has_groovy = true;
                    found_any = true;
                }
                _ => {}
            }
        }
    }

    found_any
}

fn resolve_jdk_spec(explicit: Option<&str>, paths: &BeanPaths) -> Result<String, BeanError> {
    if let Some(raw) = explicit {
        let parsed = JdkSpec::parse(raw)?;
        return Ok(parsed.to_string());
    }

    if let Ok(Some(current)) = get_current_global_jdk(paths) {
        return Ok(current.spec_string());
    }

    Ok("temurin@21".to_string())
}

fn resolve_lang_tool_version(lang: ProjectLang, paths: &BeanPaths) -> Option<String> {
    let (tool, fallback) = match lang {
        ProjectLang::Java => return None,
        ProjectLang::Kotlin => (ToolKind::Kotlin, "2.0.20"),
        ProjectLang::Scala => (ToolKind::Scala, "3.5.2"),
        ProjectLang::Clojure => (ToolKind::Clojure, "1.12.0.1479"),
        ProjectLang::Groovy => (ToolKind::Groovy, "4.0.24"),
    };

    if let Ok(Some(cur)) = get_current_tool_version(paths, tool) {
        return Some(cur.version);
    }
    Some(fallback.to_string())
}

/// Valida e sanitiza o nome do projeto contra caracteres e nomes reservados do Windows/POSIX.
pub fn validate_project_name(raw: &str) -> Result<String, BeanError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err(BeanError::InvalidProjectName {
            name: raw.to_string(),
            reason: "O nome não pode ser vazio, '.' ou '..'.".to_string(),
        });
    }

    if trimmed.ends_with('.') || trimmed.ends_with(' ') {
        return Err(BeanError::InvalidProjectName {
            name: raw.to_string(),
            reason: "O nome não pode terminar com ponto ou espaço.".to_string(),
        });
    }

    let forbidden = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
    if trimmed
        .chars()
        .any(|c| c.is_control() || forbidden.contains(&c))
    {
        return Err(BeanError::InvalidProjectName {
            name: raw.to_string(),
            reason: "Contém caracteres inválidos para caminhos de sistema de arquivos (< > : \" / \\ | ? *).".to_string(),
        });
    }

    let stem = trimmed.split('.').next().unwrap_or(trimmed);
    if WINDOWS_RESERVED_NAMES
        .iter()
        .any(|res| res.eq_ignore_ascii_case(stem))
    {
        return Err(BeanError::InvalidProjectName {
            name: raw.to_string(),
            reason: format!("'{stem}' é um nome de dispositivo reservado no Windows."),
        });
    }

    Ok(trimmed.to_string())
}

/// Valida e normaliza `--group` em segmentos de pacote JVM.
pub fn parse_group_segments(raw: &str) -> Result<Vec<String>, BeanError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(BeanError::InvalidGroupId {
            group: raw.to_string(),
            reason: "O group ID não pode ser vazio.".to_string(),
        });
    }

    let mut segments = Vec::new();
    for seg in trimmed.split('.') {
        if seg.is_empty() {
            return Err(BeanError::InvalidGroupId {
                group: raw.to_string(),
                reason: "Contém segmento vazio entre pontos.".to_string(),
            });
        }
        let clean = to_jvm_identifier(seg);
        if clean.is_empty() {
            return Err(BeanError::InvalidGroupId {
                group: raw.to_string(),
                reason: format!("Segmento inválido '{seg}'."),
            });
        }
        segments.push(clean);
    }

    Ok(segments)
}

/// Converte um nome de projeto em identificador de pacote JVM (`meu-app` -> `meu_app`).
pub fn to_jvm_identifier(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else if ch == '-' || ch == ' ' || ch == '.' {
            out.push('_');
        }
    }

    if out.is_empty() {
        return "app".to_string();
    }
    if out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

/// Normaliza segmento de namespace Clojure (`meu_app` -> `meu-app`).
pub fn to_clojure_ns_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' {
            out.push(ch.to_ascii_lowercase());
        } else if ch == '_' || ch == ' ' || ch == '.' {
            out.push('-');
        }
    }
    if out.is_empty() {
        "app".to_string()
    } else {
        out
    }
}

fn join_segments(mut base: PathBuf, segments: &[String]) -> PathBuf {
    for seg in segments {
        base = base.join(seg);
    }
    base
}

fn render_template(template: &str, vars: &[(&str, &str)]) -> String {
    let mut rendered = template.replace("\r\n", "\n");
    for (key, val) in vars {
        let token = format!("{{{{{key}}}}}");
        rendered = rendered.replace(&token, val);
    }
    rendered
}

/// Grava arquivos sempre em UTF-8 sem BOM com terminações LF (`\n`).
fn write_utf8_lf(path: &Path, content: &str) -> Result<(), BeanError> {
    let normalized = content.replace("\r\n", "\n");
    fs::write(path, normalized.as_bytes()).map_err(BeanError::Io)
}

fn init_git_repo_if_needed(root: &Path) {
    if root.join(".git").exists() {
        return;
    }

    match Command::new("git").arg("init").current_dir(root).output() {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            eprintln!("Aviso: `git init` retornou erro: {}", stderr.trim());
        }
        Err(_) => {
            eprintln!("Aviso: executável `git` não encontrado no PATH; repositório Git não inicializado.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn validates_and_sanitizes_project_names_for_windows_and_jvm() {
        assert_eq!(validate_project_name("meu-app").unwrap(), "meu-app");
        assert_eq!(to_jvm_identifier("meu-app"), "meu_app");
        assert_eq!(to_jvm_identifier("123app"), "_123app");
        assert_eq!(to_clojure_ns_segment("meu_app"), "meu-app");

        assert!(validate_project_name("CON").is_err());
        assert!(validate_project_name("nul.txt").is_err());
        assert!(validate_project_name("bad:name").is_err());
        assert!(validate_project_name("bad|name").is_err());
        assert!(validate_project_name("..").is_err());
    }

    #[test]
    fn scaffolds_kotlin_app_with_expected_tree_and_valid_manifest() {
        let tmp = tempdir().unwrap();
        let bean_home = BeanPaths::from_root(tmp.path().join(".bean"));
        let opts = ScaffoldOptions {
            lang: ProjectLang::Kotlin,
            group: "org.acme".to_string(),
            lib: false,
            jdk: Some("temurin@21".to_string()),
            no_git: false,
            force: false,
        };

        let res = create_new_project(tmp.path(), "demo-app", &opts, &bean_home).unwrap();
        let root = res.root;

        assert!(root.join("Bean.toml").is_file());
        assert!(root.join(".gitignore").is_file());
        assert!(root.join("src/main/resources/.gitkeep").is_file());
        assert!(
            root.join("src")
                .join("main")
                .join("kotlin")
                .join("org")
                .join("acme")
                .join("demo_app")
                .join("Main.kt")
                .is_file()
        );
        assert!(
            root.join("src")
                .join("test")
                .join("kotlin")
                .join("org")
                .join("acme")
                .join("demo_app")
                .join("MainTest.kt")
                .is_file()
        );

        let manifest = Manifest::from_file(&root.join("Bean.toml")).unwrap();
        assert_eq!(
            manifest.project.as_ref().unwrap().main_class.as_deref(),
            Some("org.acme.demo_app.Main")
        );
        assert_eq!(manifest.toolchain.kotlin.as_deref(), Some("2.0.20"));
    }

    #[test]
    fn scaffolds_clojure_lib_with_expected_paths_and_namespace() {
        let tmp = tempdir().unwrap();
        let bean_home = BeanPaths::from_root(tmp.path().join(".bean"));
        let opts = ScaffoldOptions {
            lang: ProjectLang::Clojure,
            group: "org.acme".to_string(),
            lib: true,
            jdk: Some("temurin@21".to_string()),
            no_git: true,
            force: false,
        };

        let res = create_new_project(tmp.path(), "demo-app", &opts, &bean_home).unwrap();
        let root = res.root;
        assert!(!root.join(".gitignore").exists());
        assert!(!root.join(".git").exists());

        let core_path = root
            .join("src")
            .join("main")
            .join("clojure")
            .join("org")
            .join("acme")
            .join("demo_app")
            .join("core.clj");
        let test_path = root
            .join("test")
            .join("org")
            .join("acme")
            .join("demo_app")
            .join("core_test.clj");

        assert!(core_path.is_file());
        assert!(test_path.is_file());

        let core_src = fs::read_to_string(core_path).unwrap();
        assert!(core_src.contains("(ns org.acme.demo-app.core)"));
        assert!(!core_src.contains("\r\n"));

        let manifest = Manifest::from_file(&root.join("Bean.toml")).unwrap();
        assert_eq!(manifest.project.unwrap().main_class, None);
        assert!(manifest.toolchain.clojure.is_some());
    }

    #[test]
    fn init_preserves_existing_sources_and_infers_polyglot_toolchain() {
        let tmp = tempdir().unwrap();
        let proj = tmp.path().join("legacy-svc");
        let java_file = proj.join("src/main/java/com/acme/App.java");
        let kt_file = proj.join("src/main/kotlin/com/acme/Helper.kt");
        fs::create_dir_all(java_file.parent().unwrap()).unwrap();
        fs::create_dir_all(kt_file.parent().unwrap()).unwrap();
        fs::write(&java_file, b"class App {}").unwrap();
        fs::write(&kt_file, b"class Helper").unwrap();

        let bean_home = BeanPaths::from_root(tmp.path().join(".bean"));
        let opts = ScaffoldOptions {
            lang: ProjectLang::Java,
            group: "com.acme".to_string(),
            lib: false,
            jdk: Some("temurin@21".to_string()),
            no_git: true,
            force: false,
        };

        let res = init_existing_project(&proj, &opts, &bean_home).unwrap();
        assert!(res.detected_existing);
        assert_eq!(fs::read(&java_file).unwrap(), b"class App {}");
        assert_eq!(fs::read(&kt_file).unwrap(), b"class Helper");
        assert!(!proj.join("src/main/java/com/acme/legacy_svc/Main.java").exists());

        let manifest = Manifest::from_file(&proj.join("Bean.toml")).unwrap();
        assert_eq!(manifest.project.unwrap().name, "legacy-svc");
        assert!(manifest.toolchain.kotlin.is_some());
        let build = manifest.build.unwrap();
        assert!(build.source_dirs.contains(&"src/main/java".to_string()));
        assert!(build.source_dirs.contains(&"src/main/kotlin".to_string()));
    }
}
