use std::fmt;
use std::path::{Path, PathBuf};

use crate::error::BeanError;

fn validate_coord_part(part: &str, is_group: bool, raw: &str) -> Result<(), BeanError> {
    if part.is_empty()
        || part == "."
        || part == ".."
        || part.contains('/')
        || part.contains('\\')
        || part.contains("..")
        || part.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(BeanError::InvalidMavenCoord(raw.to_string()));
    }
    if is_group {
        for seg in part.split('.') {
            if seg.is_empty() || seg == "." || seg == ".." {
                return Err(BeanError::InvalidMavenCoord(raw.to_string()));
            }
        }
    }
    Ok(())
}

/// Identificador `grupo:artefato` sem versão.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GroupArtifact {
    pub group: String,
    pub artifact: String,
}

impl GroupArtifact {
    pub fn parse(raw: &str) -> Result<Self, BeanError> {
        let trimmed = raw.trim();
        let parts: Vec<&str> = trimmed.split(':').collect();
        if parts.len() != 2 {
            return Err(BeanError::InvalidMavenCoord(raw.to_string()));
        }
        validate_coord_part(parts[0], true, raw)?;
        validate_coord_part(parts[1], false, raw)?;
        Ok(Self {
            group: parts[0].to_string(),
            artifact: parts[1].to_string(),
        })
    }

    pub fn key(&self) -> String {
        format!("{}:{}", self.group, self.artifact)
    }

    /// Constrói caminho de diretório relativo agnóstico de SO para o grupo (`com.foo` -> `com/foo`).
    pub fn group_rel_path(&self) -> PathBuf {
        let mut p = PathBuf::new();
        for seg in self.group.split('.') {
            p = p.join(seg);
        }
        p
    }

    pub fn metadata_url(&self, repo_base: &str) -> String {
        let group_url = self.group.replace('.', "/");
        format!(
            "{}/{group_url}/{}/maven-metadata.xml",
            repo_base.trim_end_matches('/'),
            self.artifact
        )
    }
}

impl fmt::Display for GroupArtifact {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.group, self.artifact)
    }
}

/// Coordenada Maven completa `grupo:artefato:versao`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MavenCoord {
    pub group: String,
    pub artifact: String,
    pub version: String,
}

impl MavenCoord {
    pub fn new(group: impl Into<String>, artifact: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            group: group.into(),
            artifact: artifact.into(),
            version: version.into(),
        }
    }

    pub fn try_new(
        group: impl Into<String>,
        artifact: impl Into<String>,
        version: impl Into<String>,
    ) -> Result<Self, BeanError> {
        let coord = Self::new(group, artifact, version);
        coord.validate()?;
        Ok(coord)
    }

    pub fn validate(&self) -> Result<(), BeanError> {
        let raw = format!("{}:{}:{}", self.group, self.artifact, self.version);
        validate_coord_part(&self.group, true, &raw)?;
        validate_coord_part(&self.artifact, false, &raw)?;
        validate_coord_part(&self.version, false, &raw)?;
        Ok(())
    }

    pub fn group_artifact(&self) -> GroupArtifact {
        GroupArtifact {
            group: self.group.clone(),
            artifact: self.artifact.clone(),
        }
    }

    pub fn pom_filename(&self) -> String {
        format!("{}-{}.pom", self.artifact, self.version)
    }

    pub fn jar_filename(&self) -> String {
        format!("{}-{}.jar", self.artifact, self.version)
    }

    /// Caminho relativo em `~/.bean/cache/poms/` usando `PathBuf::join`.
    pub fn cache_pom_path(&self, poms_root: &Path) -> PathBuf {
        self.artifact_dir(poms_root).join(self.pom_filename())
    }

    pub fn safe_cache_pom_path(&self, poms_root: &Path) -> Result<PathBuf, BeanError> {
        let dir = self.safe_artifact_dir(poms_root)?;
        let path = dir.join(self.pom_filename());
        if !path.starts_with(poms_root) {
            return Err(BeanError::InvalidMavenCoord(self.to_string()));
        }
        Ok(path)
    }

    /// Caminho relativo em `~/.bean/cache/jars/` usando `PathBuf::join`.
    pub fn cache_jar_path(&self, jars_root: &Path) -> PathBuf {
        self.artifact_dir(jars_root).join(self.jar_filename())
    }

    pub fn safe_cache_jar_path(&self, jars_root: &Path) -> Result<PathBuf, BeanError> {
        let dir = self.safe_artifact_dir(jars_root)?;
        let path = dir.join(self.jar_filename());
        if !path.starts_with(jars_root) {
            return Err(BeanError::InvalidMavenCoord(self.to_string()));
        }
        Ok(path)
    }

    pub fn cache_jar_sha256_path(&self, jars_root: &Path) -> PathBuf {
        self.artifact_dir(jars_root)
            .join(format!("{}.sha256", self.jar_filename()))
    }

    pub fn safe_cache_jar_sha256_path(&self, jars_root: &Path) -> Result<PathBuf, BeanError> {
        let dir = self.safe_artifact_dir(jars_root)?;
        let path = dir.join(format!("{}.sha256", self.jar_filename()));
        if !path.starts_with(jars_root) {
            return Err(BeanError::InvalidMavenCoord(self.to_string()));
        }
        Ok(path)
    }

    fn safe_artifact_dir(&self, root: &Path) -> Result<PathBuf, BeanError> {
        self.validate()?;
        let dir = self.artifact_dir(root);
        if !dir.starts_with(root) {
            return Err(BeanError::InvalidMavenCoord(self.to_string()));
        }
        Ok(dir)
    }

    fn artifact_dir(&self, root: &Path) -> PathBuf {
        root.join(self.group_artifact().group_rel_path())
            .join(&self.artifact)
            .join(&self.version)
    }

    pub fn is_snapshot(&self) -> bool {
        self.version.ends_with("-SNAPSHOT")
    }

    pub fn snapshot_metadata_url(&self, repo_base: &str) -> String {
        let group_url = self.group.replace('.', "/");
        format!(
            "{}/{group_url}/{}/{}/maven-metadata.xml",
            repo_base.trim_end_matches('/'),
            self.artifact,
            self.version
        )
    }

    pub fn pom_url_with_version(&self, repo_base: &str, resolved_version: &str) -> String {
        let group_url = self.group.replace('.', "/");
        format!(
            "{}/{group_url}/{}/{}/{}-{}.pom",
            repo_base.trim_end_matches('/'),
            self.artifact,
            self.version,
            self.artifact,
            resolved_version
        )
    }

    pub fn jar_url_with_version(&self, repo_base: &str, resolved_version: &str) -> String {
        let group_url = self.group.replace('.', "/");
        format!(
            "{}/{group_url}/{}/{}/{}-{}.jar",
            repo_base.trim_end_matches('/'),
            self.artifact,
            self.version,
            self.artifact,
            resolved_version
        )
    }

    pub fn pom_url(&self, repo_base: &str) -> String {
        let group_url = self.group.replace('.', "/");
        format!(
            "{}/{group_url}/{}/{}/{}",
            repo_base.trim_end_matches('/'),
            self.artifact,
            self.version,
            self.pom_filename()
        )
    }

    pub fn jar_url(&self, repo_base: &str) -> String {
        let group_url = self.group.replace('.', "/");
        format!(
            "{}/{group_url}/{}/{}/{}",
            repo_base.trim_end_matches('/'),
            self.artifact,
            self.version,
            self.jar_filename()
        )
    }
}

impl fmt::Display for MavenCoord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.group, self.artifact, self.version)
    }
}

/// Faz parsing de entrada do `bean add`: `grupo:artefato` ou `grupo:artefato:versao`.
pub fn parse_add_spec(raw: &str) -> Result<(GroupArtifact, Option<String>), BeanError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return Err(BeanError::InvalidMavenCoord(raw.to_string()));
    }

    let parts: Vec<&str> = trimmed.split(':').collect();
    match parts.as_slice() {
        [group, artifact] if !group.is_empty() && !artifact.is_empty() => Ok((
            GroupArtifact {
                group: (*group).to_string(),
                artifact: (*artifact).to_string(),
            },
            None,
        )),
        [group, artifact, version]
            if !group.is_empty() && !artifact.is_empty() && !version.is_empty() =>
        {
            Ok((
                GroupArtifact {
                    group: (*group).to_string(),
                    artifact: (*artifact).to_string(),
                },
                Some((*version).to_string()),
            ))
        }
        _ => Err(BeanError::InvalidMavenCoord(raw.to_string())),
    }
}

/// Faz parsing de entrada do `bean remove`: aceita `grupo:artefato` (ou `grupo:artefato:versao`).
pub fn parse_remove_spec(raw: &str) -> Result<GroupArtifact, BeanError> {
    let (ga, _) = parse_add_spec(raw)?;
    Ok(ga)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_add_and_remove_coordinates() {
        let (ga, ver) = parse_add_spec("org.slf4j:slf4j-api:2.0.16").unwrap();
        assert_eq!(ga.group, "org.slf4j");
        assert_eq!(ga.artifact, "slf4j-api");
        assert_eq!(ver.as_deref(), Some("2.0.16"));

        let (ga2, ver2) = parse_add_spec("org.slf4j:slf4j-api").unwrap();
        assert_eq!(ga2.key(), "org.slf4j:slf4j-api");
        assert_eq!(ver2, None);

        assert!(parse_add_spec("invalid").is_err());
        assert!(parse_add_spec("a:b:c:d").is_err());
        assert!(parse_add_spec("a:b:").is_err());
    }

    #[test]
    fn builds_os_agnostic_cache_paths_and_maven_urls() {
        let coord = MavenCoord::new("com.fasterxml.jackson.core", "jackson-databind", "2.18.1");
        let jar_path = coord.cache_jar_path(Path::new("/cache/jars"));
        assert!(jar_path.ends_with(
            Path::new("com")
                .join("fasterxml")
                .join("jackson")
                .join("core")
                .join("jackson-databind")
                .join("2.18.1")
                .join("jackson-databind-2.18.1.jar")
        ));
        assert_eq!(
            coord.jar_url("https://repo1.maven.org/maven2"),
            "https://repo1.maven.org/maven2/com/fasterxml/jackson/core/jackson-databind/2.18.1/jackson-databind-2.18.1.jar"
        );
    }

    #[test]
    fn rejects_path_traversal_and_invalid_coordinates() {
        assert!(MavenCoord::try_new("com.ex", "lib", "1.0/../../../../tmp/pwned").is_err());
        assert!(MavenCoord::try_new("com.ex", "lib", "1.0\\..\\pwned").is_err());
        assert!(MavenCoord::try_new("com..ex", "lib", "1.0").is_err());
        assert!(MavenCoord::try_new("com.ex", "..", "1.0").is_err());
        assert!(MavenCoord::try_new("com.ex", "lib", "1.0\0").is_err());
        assert!(MavenCoord::try_new("", "lib", "1.0").is_err());

        let bad = MavenCoord::new("com.ex", "lib", "1.0/../../../../../../../tmp/pwned");
        assert!(bad.safe_cache_pom_path(Path::new("/cache/poms")).is_err());
        assert!(bad.safe_cache_jar_path(Path::new("/cache/jars")).is_err());
    }
}
