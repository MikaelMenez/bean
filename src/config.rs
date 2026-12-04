use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::BeanError;
use crate::project::Manifest;

/// Estrutura de diretórios e arquivos gerenciados pelo `bean` em `~/.bean/`.
#[derive(Debug, Clone)]
pub struct BeanPaths {
    pub root: PathBuf,
}

impl BeanPaths {
    /// Resolve o diretório raiz (`~/.bean` ou `$BEAN_HOME` se definido).
    pub fn resolve() -> Result<Self, BeanError> {
        if let Ok(custom) = std::env::var("BEAN_HOME")
            && !custom.trim().is_empty()
        {
            return Ok(Self {
                root: PathBuf::from(custom),
            });
        }

        let home = dirs::home_dir().ok_or(BeanError::HomeDirNotFound)?;
        Ok(Self {
            root: home.join(".bean"),
        })
    }

    #[cfg(test)]
    pub fn from_root(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn jdks_dir(&self) -> PathBuf {
        self.root.join("jdks")
    }

    pub fn tools_dir(&self) -> PathBuf {
        self.root.join("tools")
    }

    pub fn tool_dir(&self, tool_name: &str) -> PathBuf {
        self.tools_dir().join(tool_name)
    }

    pub fn tool_current_link(&self, tool_name: &str) -> PathBuf {
        self.tool_dir(tool_name).join("current")
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }

    pub fn cache_jars_dir(&self) -> PathBuf {
        self.cache_dir().join("jars")
    }

    pub fn cache_poms_dir(&self) -> PathBuf {
        self.cache_dir().join("poms")
    }

    pub fn archives_dir(&self) -> PathBuf {
        self.cache_dir().join("archives")
    }

    pub fn staging_dir(&self) -> PathBuf {
        self.cache_dir().join("staging")
    }

    pub fn index_cache_path(&self) -> PathBuf {
        self.cache_dir().join("jdks-index.json")
    }

    pub fn tools_index_cache_path(&self) -> PathBuf {
        self.cache_dir().join("tools-index.json")
    }

    pub fn current_link(&self) -> PathBuf {
        self.root.join("current")
    }

    pub fn config_path(&self) -> PathBuf {
        self.root.join("config.toml")
    }

    /// Garante que a estrutura base de diretórios exista em `~/.bean/`.
    pub fn ensure_layout(&self) -> Result<(), BeanError> {
        fs::create_dir_all(self.jdks_dir()).map_err(BeanError::Io)?;
        fs::create_dir_all(self.tools_dir()).map_err(BeanError::Io)?;
        fs::create_dir_all(self.cache_jars_dir()).map_err(BeanError::Io)?;
        fs::create_dir_all(self.cache_poms_dir()).map_err(BeanError::Io)?;
        fs::create_dir_all(self.archives_dir()).map_err(BeanError::Io)?;
        fs::create_dir_all(self.staging_dir()).map_err(BeanError::Io)?;
        Ok(())
    }
}

/// Preferências globais armazenadas em `~/.bean/config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GlobalConfig {
    pub default_distribution: String,
    pub cache_ttl_hours: u64,
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self {
            default_distribution: "temurin".to_string(),
            cache_ttl_hours: 6,
        }
    }
}

impl GlobalConfig {
    pub fn load(path: &Path) -> Result<Self, BeanError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let content = fs::read_to_string(path).map_err(BeanError::Io)?;
        toml::from_str(&content).map_err(|source| BeanError::TomlRead {
            path: path.to_path_buf(),
            source,
        })
    }
}

/// Procura `Bean.toml` via `Manifest::discover` e lê `[toolchain].<key>`.
pub fn find_project_toolchain_value(
    start_dir: &Path,
    key: &str,
) -> Result<Option<(PathBuf, String)>, BeanError> {
    let (root, manifest) = match Manifest::discover(start_dir) {
        Ok(found) => found,
        Err(BeanError::ManifestNotFound(_)) => return Ok(None),
        Err(err) => return Err(err),
    };

    let val = match key {
        "jdk" => manifest.toolchain.jdk,
        "kotlin" => manifest.toolchain.kotlin,
        "scala" => manifest.toolchain.scala,
        "clojure" => manifest.toolchain.clojure,
        "groovy" => manifest.toolchain.groovy,
        _ => None,
    };

    Ok(val.map(|v| (root.join("Bean.toml"), v)))
}

/// Atualiza ou cria `Bean.toml` no diretório informado usando `Manifest`, fixando `[toolchain].<key>`.
pub fn write_project_toolchain_value(
    dir: &Path,
    key: &str,
    value: &str,
) -> Result<PathBuf, BeanError> {
    let manifest_path = dir.join("Bean.toml");
    let mut manifest = if manifest_path.exists() {
        Manifest::from_file(&manifest_path)?
    } else {
        Manifest::default()
    };

    match key {
        "jdk" => manifest.toolchain.jdk = Some(value.to_string()),
        "kotlin" => manifest.toolchain.kotlin = Some(value.to_string()),
        "scala" => manifest.toolchain.scala = Some(value.to_string()),
        "clojure" => manifest.toolchain.clojure = Some(value.to_string()),
        "groovy" => manifest.toolchain.groovy = Some(value.to_string()),
        other => {
            return Err(BeanError::ManifestValidation {
                path: manifest_path,
                message: format!("Chave de toolchain desconhecida: '{other}'"),
            });
        }
    }

    manifest.save(&manifest_path)?;
    Ok(manifest_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn finds_bean_toml_in_parent_directories() {
        let tmp = tempdir().unwrap();
        let nested = tmp.path().join("apps").join("service");
        fs::create_dir_all(&nested).unwrap();

        fs::write(
            tmp.path().join("Bean.toml"),
            "[toolchain]\njdk = \"temurin@21\"\nkotlin = \"2.0.20\"\n",
        )
        .unwrap();

        let found_jdk = find_project_toolchain_value(&nested, "jdk").unwrap().unwrap();
        assert_eq!(found_jdk.0, tmp.path().join("Bean.toml"));
        assert_eq!(found_jdk.1, "temurin@21");

        let found_kt = find_project_toolchain_value(&nested, "kotlin")
            .unwrap()
            .unwrap();
        assert_eq!(found_kt.1, "2.0.20");
    }

    #[test]
    fn write_project_toolchain_preserves_other_sections() {
        let tmp = tempdir().unwrap();
        fs::write(
            tmp.path().join("Bean.toml"),
            "[project]\nname = \"demo\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        write_project_toolchain_value(tmp.path(), "jdk", "zulu@17.0.13").unwrap();
        write_project_toolchain_value(tmp.path(), "kotlin", "2.0.20").unwrap();
        let content = fs::read_to_string(tmp.path().join("Bean.toml")).unwrap();
        assert!(content.contains("name = \"demo\""));
        assert!(content.contains("jdk = \"zulu@17.0.13\""));
        assert!(content.contains("kotlin = \"2.0.20\""));
    }

    #[test]
    fn loads_default_config_when_missing() {
        let tmp = tempdir().unwrap();
        let cfg = GlobalConfig::load(&tmp.path().join("config.toml")).unwrap();
        assert_eq!(cfg.default_distribution, "temurin");
        assert_eq!(cfg.cache_ttl_hours, 6);
    }
}
