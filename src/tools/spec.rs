use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::BeanError;

/// Ferramentas standalone gerenciadas pelo módulo `bean tools`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolKind {
    Kotlin,
    Scala,
    Clojure,
    Groovy,
}

impl ToolKind {
    pub const fn all() -> [Self; 4] {
        [Self::Kotlin, Self::Scala, Self::Clojure, Self::Groovy]
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Kotlin => "kotlin",
            Self::Scala => "scala",
            Self::Clojure => "clojure",
            Self::Groovy => "groovy",
        }
    }

    /// Nome base do executável principal usado por `resolve_tool_binary`.
    pub const fn primary_binary_name(self) -> &'static str {
        match self {
            Self::Kotlin => "kotlinc",
            Self::Scala => "scalac",
            Self::Clojure => "clojure",
            Self::Groovy => "groovyc",
        }
    }

    /// Lista ordenada de possíveis nomes de arquivo executável em `bin/` para o SO alvo.
    pub fn binary_candidates(self, target_os: &str) -> Vec<String> {
        let base = self.primary_binary_name();
        if target_os == "windows" {
            vec![
                format!("{base}.bat"),
                format!("{base}.cmd"),
                format!("{base}.exe"),
                base.to_string(),
            ]
        } else {
            vec![base.to_string()]
        }
    }
}

impl fmt::Display for ToolKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ToolKind {
    type Err = BeanError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "kotlin" => Ok(Self::Kotlin),
            "scala" => Ok(Self::Scala),
            "clojure" => Ok(Self::Clojure),
            "groovy" => Ok(Self::Groovy),
            other => Err(BeanError::UnsupportedTool(other.to_string())),
        }
    }
}

/// Especificação `<tool>` ou `<tool>@<versao>` informada pelo usuário.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolSpec {
    pub tool: ToolKind,
    pub version: Option<String>,
}

impl ToolSpec {
    pub fn parse(raw: &str) -> Result<Self, BeanError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(BeanError::InvalidToolSpec(raw.to_string()));
        }

        if let Some((tool_part, version_part)) = trimmed.split_once('@') {
            let tool = ToolKind::from_str(tool_part)?;
            let version = version_part.trim();
            if !is_valid_tool_version(version) {
                return Err(BeanError::InvalidToolSpec(raw.to_string()));
            }
            return Ok(Self {
                tool,
                version: Some(version.to_string()),
            });
        }

        let tool = ToolKind::from_str(trimmed)?;
        Ok(Self {
            tool,
            version: None,
        })
    }
}

impl fmt::Display for ToolSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.version {
            Some(v) => write!(f, "{}@{v}", self.tool),
            None => write!(f, "{}", self.tool),
        }
    }
}

/// Compara versões de ferramentas (ex: `2.5.0` > `2.4.21`, `1.12.8.1686` > `1.12.7.1681`).
pub fn compare_tool_versions(a: &str, b: &str) -> Ordering {
    let parse_nums = |v: &str| -> (Vec<u64>, bool, String) {
        let (main, is_pre) = match v.split_once('-') {
            Some((m, _)) => (m, true),
            None => (v, false),
        };
        let nums = main
            .split('.')
            .map(|seg| seg.parse::<u64>().unwrap_or(0))
            .collect();
        (nums, is_pre, v.to_string())
    };

    let (va, pre_a, raw_a) = parse_nums(a);
    let (vb, pre_b, raw_b) = parse_nums(b);
    let max_len = va.len().max(vb.len());

    for i in 0..max_len {
        let na = va.get(i).copied().unwrap_or(0);
        let nb = vb.get(i).copied().unwrap_or(0);
        match na.cmp(&nb) {
            Ordering::Equal => continue,
            ord => return ord,
        }
    }

    // Estável vem depois (maior) que pré-release da mesma versão numérica.
    match (pre_a, pre_b) {
        (false, true) => Ordering::Greater,
        (true, false) => Ordering::Less,
        _ => raw_a.cmp(&raw_b),
    }
}

fn is_valid_tool_version(v: &str) -> bool {
    !v.is_empty()
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tool_specs() {
        let s1 = ToolSpec::parse("kotlin").unwrap();
        assert_eq!(s1.tool, ToolKind::Kotlin);
        assert_eq!(s1.version, None);

        let s2 = ToolSpec::parse("kotlin@2.0.20").unwrap();
        assert_eq!(s2.tool, ToolKind::Kotlin);
        assert_eq!(s2.version.as_deref(), Some("2.0.20"));

        let s3 = ToolSpec::parse("Clojure@1.12.0.1479").unwrap();
        assert_eq!(s3.tool, ToolKind::Clojure);
        assert_eq!(s3.version.as_deref(), Some("1.12.0.1479"));
    }

    #[test]
    fn rejects_invalid_tool_specs() {
        assert!(ToolSpec::parse("").is_err());
        assert!(ToolSpec::parse("python").is_err());
        assert!(ToolSpec::parse("kotlin@").is_err());
        assert!(ToolSpec::parse("kotlin@2.0/../../bad").is_err());
    }

    #[test]
    fn selects_platform_specific_binary_candidates() {
        assert_eq!(
            ToolKind::Kotlin.binary_candidates("linux"),
            vec!["kotlinc"]
        );
        assert_eq!(
            ToolKind::Kotlin.binary_candidates("windows")[0],
            "kotlinc.bat"
        );
        assert_eq!(
            ToolKind::Scala.binary_candidates("windows")[0],
            "scalac.bat"
        );
        assert_eq!(
            ToolKind::Groovy.binary_candidates("macos"),
            vec!["groovyc"]
        );
    }

    #[test]
    fn compares_tool_versions_correctly() {
        assert_eq!(compare_tool_versions("2.5.0", "2.4.21"), Ordering::Greater);
        assert_eq!(compare_tool_versions("3.10.1", "3.3.9"), Ordering::Greater);
        assert_eq!(
            compare_tool_versions("1.12.8.1686", "1.12.7.1681"),
            Ordering::Greater
        );
    }
}
