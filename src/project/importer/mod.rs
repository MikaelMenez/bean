pub mod gradle;
pub mod maven;

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::cli::{ImportArgs, ImportCleanArgs, ImportCommand};
use crate::config::BeanPaths;
use crate::deps::sync_project_dependencies;
use crate::error::BeanError;
use crate::project::manifest::{Manifest, ToolchainConfig};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildSystem {
    Maven,
    GradleKotlinDsl,
    GradleGroovyDsl,
}

impl BuildSystem {
    pub fn display_label(&self) -> &'static str {
        match self {
            Self::Maven => "Maven (pom.xml)",
            Self::GradleKotlinDsl => "Gradle Kotlin DSL (build.gradle.kts)",
            Self::GradleGroovyDsl => "Gradle Groovy DSL (build.gradle)",
        }
    }
}

impl fmt::Display for BuildSystem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_label())
    }
}

#[derive(Debug, Clone)]
pub struct DetectionResult {
    pub build_system: BuildSystem,
    pub warnings: Vec<String>,
}

pub struct BuildSystemDetector;

impl BuildSystemDetector {
    /// Detecta automaticamente o sistema de build em `root`.
    /// Prioridade: `build.gradle.kts` > `build.gradle` > `pom.xml`.
    pub fn detect(root: &Path) -> Result<DetectionResult, BeanError> {
        let has_kts = root.join("build.gradle.kts").is_file();
        let has_groovy = root.join("build.gradle").is_file();
        let has_pom = root.join("pom.xml").is_file();

        let mut warnings = Vec::new();

        let build_system = if has_kts {
            if has_pom {
                warnings.push(
                    "Detectados build.gradle.kts e pom.xml na mesma raiz; priorizando Gradle Kotlin DSL (build.gradle.kts)."
                        .to_string(),
                );
            }
            if has_groovy {
                warnings.push(
                    "Detectados build.gradle.kts e build.gradle na mesma raiz; priorizando build.gradle.kts."
                        .to_string(),
                );
            }
            BuildSystem::GradleKotlinDsl
        } else if has_groovy {
            if has_pom {
                warnings.push(
                    "Detectados build.gradle e pom.xml na mesma raiz; priorizando Gradle Groovy DSL (build.gradle)."
                        .to_string(),
                );
            }
            BuildSystem::GradleGroovyDsl
        } else if has_pom {
            BuildSystem::Maven
        } else {
            return Err(BeanError::InvalidInput(format!(
                "Nenhum sistema de build (pom.xml, build.gradle.kts ou build.gradle) encontrado em {}. Use `bean init` para inicializar um projeto sem build system anterior.",
                root.display()
            )));
        };

        Ok(DetectionResult {
            build_system,
            warnings,
        })
    }
}

#[derive(Debug, Clone)]
pub struct ImportReport {
    pub build_system: BuildSystem,
    pub toolchain: ToolchainConfig,
    pub dependencies_count: usize,
    pub dev_dependencies_count: usize,
    pub repositories_count: usize,
    pub warnings: Vec<String>,
    pub unmigrated_items: Vec<String>,
    pub commented_dependencies: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ImportOutcome {
    pub manifest: Manifest,
    pub rendered_toml: String,
    pub report: ImportReport,
    pub written_path: Option<PathBuf>,
}

/// Executa os subcomandos de `bean import`.
pub async fn run_import_command(command: ImportCommand) -> Result<(), BeanError> {
    match command {
        ImportCommand::Migrate(args) => run_import(args, false).await,
        ImportCommand::Keep(args) => run_import(args, true).await,
        ImportCommand::Clean(args) => run_import_clean(args),
    }
}

fn resolve_project_root(path: &Path) -> Result<PathBuf, BeanError> {
    let root = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_err(BeanError::Io)?.join(path)
    };
    if !root.is_dir() {
        return Err(BeanError::InvalidInput(format!(
            "Diretório de projeto não encontrado: {}",
            root.display()
        )));
    }
    Ok(root)
}

fn run_import_clean(args: ImportCleanArgs) -> Result<(), BeanError> {
    let root = resolve_project_root(&args.path)?;
    let removed = remove_legacy_files(&root)?;
    if removed.is_empty() {
        println!("Nenhum arquivo legado encontrado em {}.", root.display());
    } else {
        println!("Arquivos legados removidos: {}.", removed.join(", "));
    }
    Ok(())
}

/// Executa `bean import <migrate|keep> [PATH] [OPTIONS]`.
pub async fn run_import(args: ImportArgs, keep_legacy: bool) -> Result<(), BeanError> {
    let root = resolve_project_root(&args.path)?;

    let outcome = import_project(&root, args.dry_run, args.force)?;

    if args.dry_run {
        println!("{}", outcome.rendered_toml);
    } else if let Some(path) = &outcome.written_path {
        println!("Bean.toml gerado em {}.", path.display());
    }

    print_report(&outcome.report);

    if !args.dry_run && !args.no_sync {
        let paths = BeanPaths::resolve()?;
        let lockfile =
            sync_project_dependencies(&root, &outcome.manifest, &paths, false, false).await?;
        println!(
            "Dependências sincronizadas ({} pacotes em Bean.lock).",
            lockfile.package.len()
        );
    }

    if !args.dry_run && !keep_legacy {
        let removed = remove_legacy_files(&root)?;
        if !removed.is_empty() {
            println!("Arquivos legados removidos: {}.", removed.join(", "));
        }
    }

    Ok(())
}

fn remove_legacy_files(root: &Path) -> Result<Vec<String>, BeanError> {
    const LEGACY_FILES: &[&str] = &[
        "pom.xml",
        "mvnw",
        "mvnw.cmd",
        "build.gradle",
        "build.gradle.kts",
        "settings.gradle",
        "settings.gradle.kts",
        "gradle.properties",
        "gradlew",
        "gradlew.bat",
    ];
    const LEGACY_DIRS: &[&str] = &[".mvn", "gradle", ".gradle"];

    let mut removed = Vec::new();
    for file in LEGACY_FILES {
        let p = root.join(file);
        if p.is_file() {
            fs::remove_file(&p).map_err(BeanError::Io)?;
            removed.push((*file).to_string());
        }
    }
    for dir in LEGACY_DIRS {
        let p = root.join(dir);
        if p.is_dir() {
            fs::remove_dir_all(&p).map_err(BeanError::Io)?;
            removed.push(format!("{dir}/"));
        }
    }
    Ok(removed)
}

pub fn import_project(
    root: &Path,
    dry_run: bool,
    force: bool,
) -> Result<ImportOutcome, BeanError> {
    let manifest_path = root.join("Bean.toml");
    if manifest_path.exists() && !force && !dry_run {
        return Err(BeanError::InvalidInput(format!(
            "Bean.toml já existe em {}. Use --force para sobrescrever ou --dry-run para visualizar.",
            manifest_path.display()
        )));
    }

    let detection = BuildSystemDetector::detect(root)?;
    let mut warnings = detection.warnings;

    let mut extracted = match detection.build_system {
        BuildSystem::Maven => maven::import_maven(root)?,
        BuildSystem::GradleKotlinDsl => gradle::import_gradle(root, true)?,
        BuildSystem::GradleGroovyDsl => gradle::import_gradle(root, false)?,
    };

    warnings.append(&mut extracted.warnings);
    check_standard_layout(root, &mut warnings);

    let dependencies_count = extracted.manifest.dependencies.len();
    let dev_dependencies_count = extracted.manifest.dev_dependencies.len();
    let repositories_count = extracted.manifest.repositories.len();
    let toolchain = extracted.manifest.toolchain.clone();

    let rendered_toml = render_manifest_toml(&extracted.manifest, &extracted.commented_dependencies)?;

    let written_path = if dry_run {
        None
    } else {
        atomic_write_text(&manifest_path, &rendered_toml)?;
        Some(manifest_path)
    };

    let report = ImportReport {
        build_system: detection.build_system,
        toolchain,
        dependencies_count,
        dev_dependencies_count,
        repositories_count,
        warnings,
        unmigrated_items: extracted.unmigrated_items,
        commented_dependencies: extracted.commented_dependencies,
    };

    Ok(ImportOutcome {
        manifest: extracted.manifest,
        rendered_toml,
        report,
        written_path,
    })
}

pub(crate) struct ExtractedProject {
    pub manifest: Manifest,
    pub warnings: Vec<String>,
    pub unmigrated_items: Vec<String>,
    pub commented_dependencies: Vec<String>,
}

fn check_standard_layout(root: &Path, warnings: &mut Vec<String>) {
    let standard_dirs = [
        "src/main/java",
        "src/main/kotlin",
        "src/main/scala",
        "src/main/groovy",
        "src/main/resources",
    ];
    let has_standard = standard_dirs.iter().any(|d| root.join(d).is_dir());
    if !has_standard && root.join("src").is_dir() {
        warnings.push(
            "Diretório src/ encontrado sem layout padrão Maven/Gradle (src/main/java, src/main/kotlin, etc.). Verifique [build].source_dirs no Bean.toml se necessário."
                .to_string(),
        );
    }
}

fn render_manifest_toml(
    manifest: &Manifest,
    commented_dependencies: &[String],
) -> Result<String, BeanError> {
    let mut out = toml::to_string_pretty(manifest).map_err(|e| BeanError::InvalidInput(format!("Falha ao serializar Bean.toml: {e}")))?;

    if !commented_dependencies.is_empty() {
        out.push_str("\n# Dependências não migradas automaticamente (revise manualmente):\n");
        for item in commented_dependencies {
            out.push_str("# ");
            out.push_str(item);
            out.push('\n');
        }
    }

    Ok(out)
}

fn atomic_write_text(path: &Path, content: &str) -> Result<(), BeanError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp.{}.{}",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("Bean.toml"),
        std::process::id(),
        n
    );
    let tmp_path = parent.join(tmp_name);

    fs::write(&tmp_path, content.as_bytes()).map_err(BeanError::Io)?;
    fs::rename(&tmp_path, path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        BeanError::Io(e)
    })?;
    Ok(())
}

fn print_report(report: &ImportReport) {
    let mut tc_parts = Vec::new();
    if let Some(jdk) = &report.toolchain.jdk {
        tc_parts.push(format!("jdk={jdk}"));
    }
    if let Some(kt) = &report.toolchain.kotlin {
        tc_parts.push(format!("kotlin={kt}"));
    }
    if let Some(sc) = &report.toolchain.scala {
        tc_parts.push(format!("scala={sc}"));
    }
    if let Some(gr) = &report.toolchain.groovy {
        tc_parts.push(format!("groovy={gr}"));
    }
    let tc_summary = if tc_parts.is_empty() {
        "padrão".to_string()
    } else {
        tc_parts.join(", ")
    };

    println!(
        "Importado de {} (toolchain: {}; dependências: {} compile/runtime, {} test{}).",
        report.build_system,
        tc_summary,
        report.dependencies_count,
        report.dev_dependencies_count,
        if report.repositories_count > 0 {
            format!(", {} repositórios", report.repositories_count)
        } else {
            String::new()
        }
    );

    for w in &report.warnings {
        eprintln!("Aviso: {w}");
    }

    if !report.unmigrated_items.is_empty() {
        eprintln!("Itens não migrados / para revisão:");
        for item in &report.unmigrated_items {
            eprintln!("  - {item}");
        }
    }
}

pub(crate) fn normalize_java_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    if trimmed.is_empty() {
        return None;
    }
    let normalized = if let Some(rest) = trimmed.strip_prefix("1.") {
        rest.to_string()
    } else if let Some(rest) = trimmed.strip_prefix("VERSION_") {
        rest.strip_prefix("1_").unwrap_or(rest).to_string()
    } else {
        trimmed.to_string()
    };
    if normalized.chars().all(|c| c.is_ascii_digit()) {
        Some(format!("temurin@{normalized}"))
    } else {
        None
    }
}

pub(crate) fn dir_name_fallback(root: &Path) -> String {
    root.file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("app")
        .to_string()
}

pub(crate) fn is_maven_central_url(url: &str) -> bool {
    let u = url.trim().trim_end_matches('/');
    u == "https://repo.maven.apache.org/maven2"
        || u == "https://repo1.maven.org/maven2"
        || u == "http://repo.maven.apache.org/maven2"
        || u == "http://repo1.maven.org/maven2"
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn detects_maven_gradle_groovy_and_kotlin_dsl() {
        let dir = TempDir::new().unwrap();
        assert!(BuildSystemDetector::detect(dir.path()).is_err());

        fs::write(dir.path().join("pom.xml"), "<project/>").unwrap();
        let det = BuildSystemDetector::detect(dir.path()).unwrap();
        assert_eq!(det.build_system, BuildSystem::Maven);
        assert!(det.warnings.is_empty());

        fs::write(dir.path().join("build.gradle"), "").unwrap();
        let det = BuildSystemDetector::detect(dir.path()).unwrap();
        assert_eq!(det.build_system, BuildSystem::GradleGroovyDsl);
        assert_eq!(det.warnings.len(), 1);

        fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
        let det = BuildSystemDetector::detect(dir.path()).unwrap();
        assert_eq!(det.build_system, BuildSystem::GradleKotlinDsl);
        assert_eq!(det.warnings.len(), 2);
    }

    #[test]
    fn imports_maven_with_parent_properties_dep_mgmt_and_test_scope() {
        let dir = TempDir::new().unwrap();
        let pom = r#"
<project>
  <parent>
    <groupId>com.example</groupId>
    <artifactId>parent-app</artifactId>
    <version>2.0.0</version>
  </parent>
  <artifactId>my-service</artifactId>
  <properties>
    <maven.compiler.source>1.8</maven.compiler.source>
    <exec.mainClass>com.example.Main</exec.mainClass>
    <jackson.version>2.18.1</jackson.version>
  </properties>
  <dependencyManagement>
    <dependencies>
      <dependency>
        <groupId>org.slf4j</groupId>
        <artifactId>slf4j-api</artifactId>
        <version>2.0.16</version>
      </dependency>
    </dependencies>
  </dependencyManagement>
  <dependencies>
    <dependency>
      <groupId>com.fasterxml.jackson.core</groupId>
      <artifactId>jackson-databind</artifactId>
      <version>${jackson.version}</version>
    </dependency>
    <dependency>
      <groupId>org.slf4j</groupId>
      <artifactId>slf4j-api</artifactId>
    </dependency>
    <dependency>
      <groupId>org.junit.jupiter</groupId>
      <artifactId>junit-jupiter</artifactId>
      <version>5.11.0</version>
      <scope>test</scope>
    </dependency>
  </dependencies>
</project>
"#;
        fs::write(dir.path().join("pom.xml"), pom).unwrap();

        let outcome = import_project(dir.path(), false, false).unwrap();
        let proj = outcome.manifest.project.as_ref().unwrap();
        assert_eq!(proj.name, "my-service");
        assert_eq!(proj.group.as_deref(), Some("com.example"));
        assert_eq!(proj.version, "2.0.0");
        assert_eq!(proj.main_class.as_deref(), Some("com.example.Main"));
        assert_eq!(outcome.manifest.toolchain.jdk.as_deref(), Some("temurin@8"));
        assert_eq!(
            outcome
                .manifest
                .dependencies
                .get("com.fasterxml.jackson.core:jackson-databind")
                .map(|d| d.version()),
            Some("2.18.1")
        );
        assert_eq!(
            outcome
                .manifest
                .dependencies
                .get("org.slf4j:slf4j-api")
                .map(|d| d.version()),
            Some("2.0.16")
        );
        assert_eq!(
            outcome
                .manifest
                .dev_dependencies
                .get("org.junit.jupiter:junit-jupiter")
                .map(|d| d.version()),
            Some("5.11.0")
        );
        assert!(dir.path().join("Bean.toml").is_file());
    }

    #[test]
    fn imports_gradle_kotlin_dsl_with_catalog_and_repos() {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join("gradle")).unwrap();
        fs::write(
            dir.path().join("gradle/libs.versions.toml"),
            r#"
[versions]
slf4j = "2.0.16"

[libraries]
slf4j-api = { group = "org.slf4j", name = "slf4j-api", version.ref = "slf4j" }
"#,
        )
        .unwrap();
        fs::write(
            dir.path().join("settings.gradle.kts"),
            "rootProject.name = \"kt-app\"\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("build.gradle.kts"),
            r#"
plugins {
    kotlin("jvm") version "2.1.0"
}
group = "io.acme"
version = "1.2.3"
val jacksonVersion = "2.18.1"

kotlin {
    jvmToolchain(21)
}

repositories {
    mavenCentral()
    google()
    maven { url = uri("https://jitpack.io") }
}

dependencies {
    implementation("com.fasterxml.jackson.core:jackson-databind:$jacksonVersion")
    implementation(libs.slf4j.api)
    testImplementation("org.junit.jupiter:junit-jupiter:5.11.0")
}
"#,
        )
        .unwrap();

        let outcome = import_project(dir.path(), false, false).unwrap();
        let proj = outcome.manifest.project.as_ref().unwrap();
        assert_eq!(proj.name, "kt-app");
        assert_eq!(proj.group.as_deref(), Some("io.acme"));
        assert_eq!(proj.version, "1.2.3");
        assert_eq!(outcome.manifest.toolchain.jdk.as_deref(), Some("temurin@21"));
        assert_eq!(outcome.manifest.toolchain.kotlin.as_deref(), Some("2.1.0"));
        assert_eq!(
            outcome.manifest.repositories.get("google").map(String::as_str),
            Some("https://dl.google.com/dl/android/maven2/")
        );
        assert_eq!(
            outcome.manifest.repositories.get("jitpack").map(String::as_str),
            Some("https://jitpack.io")
        );
        assert_eq!(
            outcome
                .manifest
                .dependencies
                .get("org.slf4j:slf4j-api")
                .map(|d| d.version()),
            Some("2.0.16")
        );
        assert_eq!(
            outcome
                .manifest
                .dependencies
                .get("com.fasterxml.jackson.core:jackson-databind")
                .map(|d| d.version()),
            Some("2.18.1")
        );
        assert_eq!(
            outcome
                .manifest
                .dev_dependencies
                .get("org.junit.jupiter:junit-jupiter")
                .map(|d| d.version()),
            Some("5.11.0")
        );
    }

    #[test]
    fn imports_gradle_groovy_with_map_notation_and_quotes() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join("build.gradle"),
            r#"
group = 'com.groovy'
version = '0.5.0'
sourceCompatibility = '17'

dependencies {
    implementation group: 'com.google.guava', name: 'guava', version: '33.3.1-jre'
    testImplementation 'junit:junit:4.13.2'
}
"#,
        )
        .unwrap();

        let outcome = import_project(dir.path(), false, false).unwrap();
        assert_eq!(outcome.manifest.toolchain.jdk.as_deref(), Some("temurin@17"));
        assert_eq!(
            outcome
                .manifest
                .dependencies
                .get("com.google.guava:guava")
                .map(|d| d.version()),
            Some("33.3.1-jre")
        );
        assert_eq!(
            outcome
                .manifest
                .dev_dependencies
                .get("junit:junit")
                .map(|d| d.version()),
            Some("4.13.2")
        );
    }

    #[test]
    fn protects_existing_bean_toml_unless_force_and_supports_dry_run() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("pom.xml"), "<project><artifactId>demo</artifactId></project>").unwrap();
        fs::write(dir.path().join("Bean.toml"), "# existing").unwrap();

        assert!(import_project(dir.path(), false, false).is_err());

        let dry = import_project(dir.path(), true, false).unwrap();
        assert!(dry.written_path.is_none());
        assert!(dry.rendered_toml.contains("name = \"demo\""));
        assert_eq!(fs::read_to_string(dir.path().join("Bean.toml")).unwrap(), "# existing");

        let forced = import_project(dir.path(), false, true).unwrap();
        assert!(forced.written_path.is_some());
        assert!(fs::read_to_string(dir.path().join("Bean.toml")).unwrap().contains("name = \"demo\""));
    }

    #[test]
    fn imports_gradle_spring_boot_managed_dependencies() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join("build.gradle.kts"),
            r#"
plugins {
    kotlin("jvm") version "2.4.21"
    id("org.springframework.boot") version "4.2.0"
}

dependencies {
    implementation("org.springframework.boot:spring-boot-starter")
    implementation("org.jetbrains.kotlin:kotlin-reflect")
    testImplementation("org.springframework.boot:spring-boot-starter-test")
    testRuntimeOnly("org.junit.platform:junit-platform-launcher")
}
"#,
        )
        .unwrap();

        let outcome = import_project(dir.path(), true, false).unwrap();
        assert_eq!(
            outcome
                .manifest
                .dependencies
                .get("org.springframework.boot:spring-boot-starter")
                .map(|d| d.version()),
            Some("4.2.0")
        );
        assert_eq!(
            outcome
                .manifest
                .dependencies
                .get("org.jetbrains.kotlin:kotlin-reflect")
                .map(|d| d.version()),
            Some("2.4.21")
        );
        assert_eq!(
            outcome
                .manifest
                .dev_dependencies
                .get("org.springframework.boot:spring-boot-starter-test")
                .map(|d| d.version()),
            Some("4.2.0")
        );
        assert!(outcome
            .report
            .unmigrated_items
            .iter()
            .any(|item| item.contains("org.junit.platform:junit-platform-launcher")));
    }
}
