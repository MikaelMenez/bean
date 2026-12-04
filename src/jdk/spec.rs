use std::cmp::Ordering;
use std::fmt;

use crate::error::BeanError;

/// Especificação de JDK informada pelo usuário (`21`, `graalvm@21`, `zulu@17.0.13`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JdkSpec {
    pub distribution: Option<String>,
    pub version: String,
}

impl JdkSpec {
    /// Faz o parsing de `<SPEC>` aceitando:
    /// - `<versao>` (ex: `21`, `21.0.5`)
    /// - `<distro>@<versao>` (ex: `graalvm@21`, `zulu@17.0.13`)
    /// - `<distro>-<versao>` quando `<versao>` inicia com dígito (ex: `temurin-21.0.5`)
    pub fn parse(raw: &str) -> Result<Self, BeanError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(BeanError::InvalidSpec(raw.to_string()));
        }

        if let Some((distro, version)) = trimmed.split_once('@') {
            return Self::from_parts(Some(distro), version, raw);
        }

        if let Some((distro, version)) = trimmed.split_once('-')
            && !distro.is_empty()
            && version.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            return Self::from_parts(Some(distro), version, raw);
        }

        Self::from_parts(None, trimmed, raw)
    }

    fn from_parts(distro: Option<&str>, version: &str, raw: &str) -> Result<Self, BeanError> {
        let clean_version = strip_build_metadata(version.trim());
        if !is_valid_version(clean_version) {
            return Err(BeanError::InvalidSpec(raw.to_string()));
        }

        let distribution = match distro {
            Some(d) => {
                let d = d.trim().to_ascii_lowercase();
                if d.is_empty() || !d.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    return Err(BeanError::InvalidSpec(raw.to_string()));
                }
                Some(d)
            }
            None => None,
        };

        Ok(Self {
            distribution,
            version: clean_version.to_string(),
        })
    }

    /// Retorna `true` se a versão especifica apenas a major (ex: `"21"`).
    pub fn is_major_only(&self) -> bool {
        !self.version.contains('.')
    }

    /// Resolve a distribuição efetiva usando o fallback configurado.
    pub fn resolved_distribution<'a>(&'a self, default_distro: &'a str) -> &'a str {
        self.distribution.as_deref().unwrap_or(default_distro)
    }
}

impl fmt::Display for JdkSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.distribution {
            Some(d) => write!(f, "{d}@{}", self.version),
            None => write!(f, "{}", self.version),
        }
    }
}

/// Remove metadados de build (`+11`) mantendo a versão limpa (`21.0.5+11` -> `21.0.5`).
pub fn strip_build_metadata(version: &str) -> &str {
    version.split('+').next().unwrap_or(version)
}

/// Verifica se uma versão instalada corresponde à versão solicitada.
pub fn version_matches(requested: &str, candidate: &str) -> bool {
    let req = strip_build_metadata(requested);
    let cand = strip_build_metadata(candidate);

    if !req.contains('.') {
        cand == req || cand.starts_with(&format!("{req}."))
    } else {
        cand == req
    }
}

/// Compara duas strings de versão Java numericamente por segmento (`21.0.13` > `21.0.5` > `17.0.13`).
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let parse_segments = |v: &str| -> (Vec<u64>, u64) {
        let mut parts = v.split('+');
        let main = parts.next().unwrap_or("");
        let build = parts
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let nums = main
            .split('.')
            .map(|seg| seg.parse::<u64>().unwrap_or(0))
            .collect();
        (nums, build)
    };

    let (va, ba) = parse_segments(a);
    let (vb, bb) = parse_segments(b);
    let max_len = va.len().max(vb.len());

    for i in 0..max_len {
        let na = va.get(i).copied().unwrap_or(0);
        let nb = vb.get(i).copied().unwrap_or(0);
        match na.cmp(&nb) {
            Ordering::Equal => continue,
            non_eq => return non_eq,
        }
    }

    ba.cmp(&bb)
}

fn is_valid_version(v: &str) -> bool {
    if v.is_empty() {
        return false;
    }
    v.split('.').all(|seg| !seg.is_empty() && seg.chars().all(|c| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_various_jdk_specs() {
        let s1 = JdkSpec::parse("21").unwrap();
        assert_eq!(s1.distribution, None);
        assert_eq!(s1.version, "21");
        assert!(s1.is_major_only());

        let s2 = JdkSpec::parse("graalvm@21").unwrap();
        assert_eq!(s2.distribution.as_deref(), Some("graalvm"));
        assert_eq!(s2.version, "21");

        let s3 = JdkSpec::parse("zulu@17.0.13").unwrap();
        assert_eq!(s3.distribution.as_deref(), Some("zulu"));
        assert_eq!(s3.version, "17.0.13");
        assert!(!s3.is_major_only());

        let s4 = JdkSpec::parse("temurin-21.0.5").unwrap();
        assert_eq!(s4.distribution.as_deref(), Some("temurin"));
        assert_eq!(s4.version, "21.0.5");
    }

    #[test]
    fn rejects_invalid_specs() {
        assert!(JdkSpec::parse("").is_err());
        assert!(JdkSpec::parse("@21").is_err());
        assert!(JdkSpec::parse("temurin@").is_err());
        assert!(JdkSpec::parse("temurin@abc").is_err());
    }

    #[test]
    fn matches_major_and_exact_versions() {
        assert!(version_matches("21", "21.0.5+11"));
        assert!(version_matches("21", "21"));
        assert!(!version_matches("2", "21.0.5"));
        assert!(version_matches("17.0.13", "17.0.13+11"));
        assert!(!version_matches("17.0.13", "17.0.14"));
    }

    #[test]
    fn compares_versions_numerically() {
        assert_eq!(compare_versions("21.0.13", "21.0.5"), Ordering::Greater);
        assert_eq!(compare_versions("21.0.5+11", "21.0.5+2"), Ordering::Greater);
        assert_eq!(compare_versions("17.0.13", "21.0.1"), Ordering::Less);
    }
}
