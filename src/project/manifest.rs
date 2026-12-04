use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::BeanError;

/// Esquema oficial e fortemente tipado do arquivo `Bean.toml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectConfig>,

    #[serde(default, skip_serializing_if = "ToolchainConfig::is_empty")]
    pub toolchain: ToolchainConfig,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependencies: BTreeMap<String, DependencySpec>,

    #[serde(
        default,
        rename = "dev-dependencies",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub dev_dependencies: BTreeMap<String, DependencySpec>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub repositories: BTreeMap<String, String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<BuildConfig>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub scripts: BTreeMap<String, String>,
}

/// Metadados do projeto definidos na seção `[project]`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    pub name: String,
    pub version: String,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_class: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
}

/// Toolchains declaradas na seção `[toolchain]`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ToolchainConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jdk: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kotlin: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scala: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clojure: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub groovy: Option<String>,
}

impl ToolchainConfig {
    pub fn is_empty(&self) -> bool {
        self.jdk.is_none()
            && self.kotlin.is_none()
            && self.scala.is_none()
            && self.clojure.is_none()
            && self.groovy.is_none()
    }
}

/// Especificação de dependência em `[dependencies]` e `[dev-dependencies]`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum DependencySpec {
    Simple(String),
    Detailed(DetailedDependency),
}

impl DependencySpec {
    pub fn version(&self) -> &str {
        match self {
            Self::Simple(v) => v,
            Self::Detailed(d) => &d.version,
        }
    }
}

/// Tabela inline detalhada para dependências com exclusões ou flag opcional.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DetailedDependency {
    pub version: String,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excludes: Vec<String>,

    #[serde(default, skip_serializing_if = "is_false")]
    pub optional: bool,
}

/// Configurações de compilação e execução em `[build]`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BuildConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_dirs: Vec<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub test_dirs: Vec<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resource_dirs: Vec<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compiler_args: Vec<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jvm_args: Vec<String>,
}

impl BuildConfig {
    pub fn is_empty(&self) -> bool {
        self.source_dirs.is_empty()
            && self.test_dirs.is_empty()
            && self.resource_dirs.is_empty()
            && self.compiler_args.is_empty()
            && self.jvm_args.is_empty()
    }

    /// Retorna `source_dirs` explícitos ou infere os diretórios padrão com base em `[toolchain]`.
    #[allow(dead_code)]
    pub fn effective_source_dirs(&self, toolchain: &ToolchainConfig) -> Vec<PathBuf> {
        if !self.source_dirs.is_empty() {
            return self.source_dirs.iter().map(PathBuf::from).collect();
        }
        infer_default_source_dirs(toolchain)
    }

    /// Retorna `test_dirs` explícitos ou infere os diretórios de teste padrão com base em `[toolchain]`.
    #[allow(dead_code)]
    pub fn effective_test_dirs(&self, toolchain: &ToolchainConfig) -> Vec<PathBuf> {
        if !self.test_dirs.is_empty() {
            return self.test_dirs.iter().map(PathBuf::from).collect();
        }
        infer_default_test_dirs(toolchain)
    }
}

/// Percorre os diretórios ancestrais a partir de `start_dir` buscando o `Bean.toml` mais próximo.
pub fn find_project_root(start_dir: &Path) -> Option<PathBuf> {
    start_dir
        .ancestors()
        .find(|dir| dir.join("Bean.toml").is_file())
        .map(Path::to_path_buf)
}

impl Manifest {
    /// Carrega e valida um `Bean.toml` a partir de um caminho específico.
    pub fn from_file(path: &Path) -> Result<Self, BeanError> {
        let content = fs::read_to_string(path).map_err(BeanError::Io)?;
        Self::from_str_with_path(&content, path)
    }

    /// Faz o parsing e validação a partir de uma string TOML associada a `path`.
    pub fn from_str_with_path(content: &str, path: &Path) -> Result<Self, BeanError> {
        let manifest: Self = toml::from_str(content).map_err(|source| BeanError::TomlRead {
            path: path.to_path_buf(),
            source,
        })?;
        manifest.validate(path)?;
        Ok(manifest)
    }

    /// Descobre o `Bean.toml` mais próximo subindo pelos ancestrais de `start_dir`.
    pub fn discover(start_dir: &Path) -> Result<(PathBuf, Self), BeanError> {
        let root = find_project_root(start_dir)
            .ok_or_else(|| BeanError::ManifestNotFound(start_dir.to_path_buf()))?;
        let manifest = Self::from_file(&root.join("Bean.toml"))?;
        Ok((root, manifest))
    }

    /// Serializa o manifesto em TOML formatado, gravando em UTF-8 sem BOM com terminações `\n`.
    pub fn save(&self, path: &Path) -> Result<(), BeanError> {
        self.validate(path)?;
        let serialized = toml::to_string_pretty(self)?;
        let normalized = serialized.replace("\r\n", "\n");
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(BeanError::Io)?;
        }
        fs::write(path, normalized.as_bytes()).map_err(BeanError::Io)?;
        Ok(())
    }

    /// Valida regras semânticas do esquema do `Bean.toml`.
    pub fn validate(&self, path: &Path) -> Result<(), BeanError> {
        if let Some(proj) = &self.project {
            if proj.name.trim().is_empty() {
                return Err(BeanError::ManifestValidation {
                    path: path.to_path_buf(),
                    message: "O campo `project.name` não pode ser vazio.".to_string(),
                });
            }
            if proj.version.trim().is_empty() {
                return Err(BeanError::ManifestValidation {
                    path: path.to_path_buf(),
                    message: "O campo `project.version` não pode ser vazio.".to_string(),
                });
            }
        }

        validate_dep_map(&self.dependencies, "dependencies", path)?;
        validate_dep_map(&self.dev_dependencies, "dev-dependencies", path)?;

        for (repo_name, url) in &self.repositories {
            if url.trim().is_empty()
                || (!url.starts_with("https://") && !url.starts_with("http://"))
            {
                return Err(BeanError::ManifestValidation {
                    path: path.to_path_buf(),
                    message: format!(
                        "URL inválida em `repositories.{repo_name}`: '{url}'. Esperado esquema http:// ou https://."
                    ),
                });
            }
        }

        Ok(())
    }
}

fn validate_dep_map(
    deps: &BTreeMap<String, DependencySpec>,
    section: &str,
    path: &Path,
) -> Result<(), BeanError> {
    for (coord, spec) in deps {
        validate_coordinate(coord, section, path)?;
        if spec.version().trim().is_empty() {
            return Err(BeanError::ManifestValidation {
                path: path.to_path_buf(),
                message: format!("Versão vazia na dependência '{coord}' em `[{section}]`."),
            });
        }
        if let DependencySpec::Detailed(det) = spec {
            for ex in &det.excludes {
                validate_coordinate(ex, &format!("{section}.{coord}.excludes"), path)?;
            }
        }
    }
    Ok(())
}

/// Valida o formato `grupo:artefato` contendo exatamente um `:` e partes não vazias.
pub fn validate_coordinate(coord: &str, context: &str, path: &Path) -> Result<(), BeanError> {
    let mut parts = coord.split(':');
    let group = parts.next().unwrap_or("");
    let artifact = parts.next();
    let extra = parts.next();

    let valid = !group.is_empty()
        && artifact.is_some_and(|a| !a.is_empty())
        && extra.is_none()
        && !coord.chars().any(char::is_whitespace);

    if !valid {
        return Err(BeanError::ManifestValidation {
            path: path.to_path_buf(),
            message: format!(
                "Coordenada inválida '{coord}' em `[{context}]`. Formato obrigatório: \"grupo:artefato\" (contendo exatamente um ':')."
            ),
        });
    }
    Ok(())
}

#[allow(dead_code)]
fn infer_default_source_dirs(toolchain: &ToolchainConfig) -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from("src").join("main").join("java")];
    if toolchain.kotlin.is_some() {
        dirs.push(PathBuf::from("src").join("main").join("kotlin"));
    }
    if toolchain.scala.is_some() {
        dirs.push(PathBuf::from("src").join("main").join("scala"));
    }
    if toolchain.clojure.is_some() {
        dirs.push(PathBuf::from("src").join("main").join("clojure"));
    }
    if toolchain.groovy.is_some() {
        dirs.push(PathBuf::from("src").join("main").join("groovy"));
    }
    dirs
}

#[allow(dead_code)]
fn infer_default_test_dirs(toolchain: &ToolchainConfig) -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from("src").join("test").join("java")];
    if toolchain.kotlin.is_some() {
        dirs.push(PathBuf::from("src").join("test").join("kotlin"));
    }
    if toolchain.scala.is_some() {
        dirs.push(PathBuf::from("src").join("test").join("scala"));
    }
    if toolchain.clojure.is_some() {
        dirs.push(PathBuf::from("test"));
    }
    if toolchain.groovy.is_some() {
        dirs.push(PathBuf::from("src").join("test").join("groovy"));
    }
    dirs
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn parses_and_roundtrips_full_manifest() {
        let toml_src = r#"
[project]
name = "meu-projeto"
version = "0.1.0"
description = "Aplicação JVM gerenciada pelo bean"
group = "com.exemplo"
main_class = "com.exemplo.Main"
license = "MIT"
authors = ["Nome <email@exemplo.com>"]

[toolchain]
jdk = "temurin@21"
kotlin = "2.0.20"

[dependencies]
"org.slf4j:slf4j-api" = "2.0.16"
"com.fasterxml.jackson.core:jackson-databind" = { version = "2.18.1", excludes = ["com.fasterxml.jackson.core:jackson-annotations"] }

[dev-dependencies]
"org.junit.jupiter:junit-jupiter" = "5.11.3"

[repositories]
jitpack = "https://jitpack.io"

[build]
source_dirs = ["src/main/java", "src/main/kotlin"]
test_dirs = ["src/test/java", "src/test/kotlin"]
resource_dirs = ["src/main/resources"]
compiler_args = ["-Xlint:unchecked"]
jvm_args = ["-Xmx512m"]

[scripts]
dev = "java -Denv=dev -cp $CLASSPATH com.exemplo.Main"
"#;

        let manifest = Manifest::from_str_with_path(toml_src, Path::new("Bean.toml")).unwrap();
        let proj = manifest.project.as_ref().unwrap();
        assert_eq!(proj.name, "meu-projeto");
        assert_eq!(proj.group.as_deref(), Some("com.exemplo"));
        assert_eq!(manifest.toolchain.jdk.as_deref(), Some("temurin@21"));
        assert_eq!(manifest.toolchain.kotlin.as_deref(), Some("2.0.20"));
        assert!(matches!(
            manifest.dependencies.get("org.slf4j:slf4j-api"),
            Some(DependencySpec::Simple(v)) if v == "2.0.16"
        ));
        assert!(matches!(
            manifest.dependencies.get("com.fasterxml.jackson.core:jackson-databind"),
            Some(DependencySpec::Detailed(d)) if d.excludes == vec!["com.fasterxml.jackson.core:jackson-annotations"]
        ));

        let tmp = tempdir().unwrap();
        let out_path = tmp.path().join("Bean.toml");
        manifest.save(&out_path).unwrap();
        let reloaded = Manifest::from_file(&out_path).unwrap();
        assert_eq!(manifest, reloaded);
    }

    #[test]
    fn rejects_unknown_fields_with_deny_unknown_fields() {
        let bad = r#"
[project]
name = "demo"
version = "0.1.0"

[dependecies]
"org.slf4j:slf4j-api" = "2.0.16"
"#;
        let err = Manifest::from_str_with_path(bad, Path::new("Bean.toml")).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("dependecies"));
    }

    #[test]
    fn rejects_invalid_dependency_coordinates() {
        let bad_missing_colon = r#"
[dependencies]
"slf4j-api" = "2.0.16"
"#;
        assert!(Manifest::from_str_with_path(bad_missing_colon, Path::new("Bean.toml")).is_err());

        let bad_two_colons = r#"
[dependencies]
"org.slf4j:slf4j-api:jar" = "2.0.16"
"#;
        assert!(Manifest::from_str_with_path(bad_two_colons, Path::new("Bean.toml")).is_err());
    }

    #[test]
    fn discovers_manifest_across_parent_directories() {
        let tmp = tempdir().unwrap();
        let deep = tmp.path().join("a").join("b").join("c");
        fs::create_dir_all(&deep).unwrap();

        let m = Manifest {
            project: Some(ProjectConfig {
                name: "demo".to_string(),
                version: "0.1.0".to_string(),
                description: None,
                group: Some("com.example".to_string()),
                main_class: None,
                license: None,
                authors: vec![],
            }),
            ..Default::default()
        };
        m.save(&tmp.path().join("Bean.toml")).unwrap();

        let (root, found) = Manifest::discover(&deep).unwrap();
        assert_eq!(root, tmp.path());
        assert_eq!(found.project.unwrap().name, "demo");
    }
}
