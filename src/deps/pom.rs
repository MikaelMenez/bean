use std::collections::HashMap;

use quick_xml::Reader;
use quick_xml::events::Event;

use crate::deps::coord::{GroupArtifact, MavenCoord};
use crate::error::BeanError;

/// Referência de POM pai declarada em `<parent>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentRef {
    pub group_id: String,
    pub artifact_id: String,
    pub version: String,
}

/// Entrada em `<dependencyManagement>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedDependency {
    pub group_id: String,
    pub artifact_id: String,
    pub version: Option<String>,
    pub scope: Option<String>,
    pub dep_type: Option<String>,
    pub exclusions: Vec<GroupArtifact>,
}

/// Dependência declarada em `<dependencies>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PomDependency {
    pub group_id: String,
    pub artifact_id: String,
    pub version: Option<String>,
    pub scope: Option<String>,
    pub optional: bool,
    pub dep_type: Option<String>,
    pub classifier: Option<String>,
    pub exclusions: Vec<GroupArtifact>,
}

/// Modelo leve extraído de um arquivo `.pom` via `quick-xml`.
#[derive(Debug, Clone, Default)]
pub struct ParsedPom {
    pub group_id: Option<String>,
    pub artifact_id: Option<String>,
    pub version: Option<String>,
    pub packaging: Option<String>,
    pub parent: Option<ParentRef>,
    pub properties: HashMap<String, String>,
    pub dependency_management: Vec<ManagedDependency>,
    pub dependencies: Vec<PomDependency>,
}

#[derive(Debug, Default)]
struct DepBuilder {
    group_id: String,
    artifact_id: String,
    version: Option<String>,
    scope: Option<String>,
    optional: bool,
    dep_type: Option<String>,
    classifier: Option<String>,
    exclusions: Vec<GroupArtifact>,
    cur_ex_group: String,
    cur_ex_artifact: String,
}

impl DepBuilder {
    fn reset(&mut self) {
        *self = Self::default();
    }

    fn into_pom_dependency(self) -> Option<PomDependency> {
        if self.group_id.is_empty() || self.artifact_id.is_empty() {
            return None;
        }
        Some(PomDependency {
            group_id: self.group_id,
            artifact_id: self.artifact_id,
            version: self.version.filter(|s| !s.is_empty()),
            scope: self.scope.filter(|s| !s.is_empty()),
            optional: self.optional,
            dep_type: self.dep_type.filter(|s| !s.is_empty()),
            classifier: self.classifier.filter(|s| !s.is_empty()),
            exclusions: self.exclusions,
        })
    }

    fn into_managed_dependency(self) -> Option<ManagedDependency> {
        if self.group_id.is_empty() || self.artifact_id.is_empty() {
            return None;
        }
        Some(ManagedDependency {
            group_id: self.group_id,
            artifact_id: self.artifact_id,
            version: self.version.filter(|s| !s.is_empty()),
            scope: self.scope.filter(|s| !s.is_empty()),
            dep_type: self.dep_type.filter(|s| !s.is_empty()),
            exclusions: self.exclusions,
        })
    }
}

/// Faz parsing leve baseado em eventos XML de um arquivo `.pom`.
pub fn parse_pom(xml: &str, context: &str) -> Result<ParsedPom, BeanError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut pom = ParsedPom::default();
    let mut stack: Vec<String> = Vec::new();
    let mut text_buf = String::new();

    let mut parent_group = String::new();
    let mut parent_artifact = String::new();
    let mut parent_version = String::new();
    let mut has_parent = false;

    let mut cur_dep = DepBuilder::default();
    let mut in_dep_mgmt = false;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let tag = local_name_string(e.local_name().as_ref());
                text_buf.clear();
                if tag == "parent" && stack.as_slice() == ["project"] {
                    has_parent = true;
                } else if tag == "dependencyManagement" && stack.as_slice() == ["project"] {
                    in_dep_mgmt = true;
                } else if tag == "dependency"
                    && (stack.as_slice() == ["project", "dependencies"]
                        || stack.as_slice() == ["project", "dependencyManagement", "dependencies"])
                {
                    cur_dep.reset();
                } else if tag == "exclusion" && stack.last().map(String::as_str) == Some("exclusions")
                {
                    cur_dep.cur_ex_group.clear();
                    cur_dep.cur_ex_artifact.clear();
                }
                stack.push(tag);
            }
            Ok(Event::Text(e)) => {
                let unescaped = e.unescape().map_err(|err| BeanError::XmlParse {
                    context: context.to_string(),
                    message: err.to_string(),
                })?;
                text_buf.push_str(&unescaped);
            }
            Ok(Event::CData(e)) => {
                let txt = String::from_utf8_lossy(e.as_ref());
                text_buf.push_str(&txt);
            }
            Ok(Event::End(e)) => {
                let tag = local_name_string(e.local_name().as_ref());
                let val = text_buf.trim().to_string();

                let path: Vec<&str> = stack.iter().map(String::as_str).collect();
                match path.as_slice() {
                    ["project", "groupId"] => pom.group_id = Some(val.clone()),
                    ["project", "artifactId"] => pom.artifact_id = Some(val.clone()),
                    ["project", "version"] => pom.version = Some(val.clone()),
                    ["project", "packaging"] => pom.packaging = Some(val.clone()),

                    ["project", "parent", "groupId"] => parent_group = val.clone(),
                    ["project", "parent", "artifactId"] => parent_artifact = val.clone(),
                    ["project", "parent", "version"] => parent_version = val.clone(),

                    ["project", "properties", prop_key] if !val.is_empty() => {
                        pom.properties.insert((*prop_key).to_string(), val.clone());
                    }

                    ["project", "dependencies", "dependency", field]
                    | [
                        "project",
                        "dependencyManagement",
                        "dependencies",
                        "dependency",
                        field,
                    ] => match *field {
                        "groupId" => cur_dep.group_id = val.clone(),
                        "artifactId" => cur_dep.artifact_id = val.clone(),
                        "version" => cur_dep.version = Some(val.clone()),
                        "scope" => cur_dep.scope = Some(val.clone()),
                        "optional" => cur_dep.optional = val.eq_ignore_ascii_case("true"),
                        "type" => cur_dep.dep_type = Some(val.clone()),
                        "classifier" => cur_dep.classifier = Some(val.clone()),
                        _ => {}
                    },

                    [
                        "project",
                        "dependencies",
                        "dependency",
                        "exclusions",
                        "exclusion",
                        field,
                    ]
                    | [
                        "project",
                        "dependencyManagement",
                        "dependencies",
                        "dependency",
                        "exclusions",
                        "exclusion",
                        field,
                    ] => match *field {
                        "groupId" => cur_dep.cur_ex_group = val.clone(),
                        "artifactId" => cur_dep.cur_ex_artifact = val.clone(),
                        _ => {}
                    },
                    [
                        "project",
                        "dependencies",
                        "dependency",
                        "exclusions",
                        "exclusion",
                    ]
                    | [
                        "project",
                        "dependencyManagement",
                        "dependencies",
                        "dependency",
                        "exclusions",
                        "exclusion",
                    ] => {
                        if !cur_dep.cur_ex_group.is_empty() && !cur_dep.cur_ex_artifact.is_empty() {
                            cur_dep.exclusions.push(GroupArtifact {
                                group: std::mem::take(&mut cur_dep.cur_ex_group),
                                artifact: std::mem::take(&mut cur_dep.cur_ex_artifact),
                            });
                        }
                    }

                    ["project", "dependencies", "dependency"] => {
                        if let Some(dep) = std::mem::take(&mut cur_dep).into_pom_dependency() {
                            pom.dependencies.push(dep);
                        }
                    }
                    ["project", "dependencyManagement", "dependencies", "dependency"] => {
                        if let Some(m) = std::mem::take(&mut cur_dep).into_managed_dependency() {
                            pom.dependency_management.push(m);
                        }
                    }
                    ["project", "dependencyManagement"] => {
                        in_dep_mgmt = false;
                    }
                    _ => {}
                }

                let _ = in_dep_mgmt;
                if stack.last().is_some_and(|top| top == &tag) {
                    stack.pop();
                } else {
                    stack.pop();
                }
                text_buf.clear();
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                return Err(BeanError::XmlParse {
                    context: context.to_string(),
                    message: err.to_string(),
                });
            }
            _ => {}
        }
    }

    if has_parent
        && !parent_group.is_empty()
        && !parent_artifact.is_empty()
        && !parent_version.is_empty()
    {
        pom.parent = Some(ParentRef {
            group_id: parent_group,
            artifact_id: parent_artifact,
            version: parent_version,
        });
    }

    Ok(pom)
}

/// Extrai a versão recomendada (`<release>`, `<latest>` ou última versão estável) de `maven-metadata.xml`.
pub fn parse_maven_metadata(xml: &str, context: &str) -> Result<Option<String>, BeanError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut stack: Vec<String> = Vec::new();
    let mut text_buf = String::new();
    let mut release: Option<String> = None;
    let mut latest: Option<String> = None;
    let mut versions: Vec<String> = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                stack.push(local_name_string(e.local_name().as_ref()));
                text_buf.clear();
            }
            Ok(Event::Text(e)) => {
                let unescaped = e.unescape().map_err(|err| BeanError::XmlParse {
                    context: context.to_string(),
                    message: err.to_string(),
                })?;
                text_buf.push_str(&unescaped);
            }
            Ok(Event::End(_)) => {
                let val = text_buf.trim().to_string();
                let path: Vec<&str> = stack.iter().map(String::as_str).collect();
                match path.as_slice() {
                    ["metadata", "versioning", "release"] if !val.is_empty() => {
                        release = Some(val);
                    }
                    ["metadata", "versioning", "latest"] if !val.is_empty() => {
                        latest = Some(val);
                    }
                    ["metadata", "versioning", "versions", "version"] if !val.is_empty() => {
                        versions.push(val);
                    }
                    _ => {}
                }
                stack.pop();
                text_buf.clear();
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                return Err(BeanError::XmlParse {
                    context: context.to_string(),
                    message: err.to_string(),
                });
            }
            _ => {}
        }
    }

    Ok(release.or(latest).or_else(|| {
        versions
            .into_iter()
            .rfind(|v| !v.to_ascii_uppercase().contains("SNAPSHOT"))
    }))
}

/// Interpola placeholders `${...}` usando mapa de propriedades (com profundidade máxima para evitar ciclos).
pub fn interpolate_properties(input: &str, props: &HashMap<String, String>) -> String {
    let mut current = input.to_string();
    for _ in 0..8 {
        if !current.contains("${") {
            break;
        }
        let mut changed = false;
        let mut out = String::with_capacity(current.len());
        let mut rest = current.as_str();

        while let Some(start) = rest.find("${") {
            out.push_str(&rest[..start]);
            let after_start = &rest[start + 2..];
            if let Some(end) = after_start.find('}') {
                let key = &after_start[..end];
                if let Some(val) = props.get(key) {
                    out.push_str(val);
                    changed = true;
                } else {
                    out.push_str("${");
                    out.push_str(key);
                    out.push('}');
                }
                rest = &after_start[end + 1..];
            } else {
                out.push_str(&rest[start..]);
                rest = "";
                break;
            }
        }
        out.push_str(rest);
        current = out;
        if !changed {
            break;
        }
    }
    current
}

/// Constrói o mapa completo de propriedades do projeto combinando propriedades herdadas do pai + locais.
pub fn build_effective_properties(
    coord: &MavenCoord,
    pom: &ParsedPom,
    parent_props: Option<&HashMap<String, String>>,
) -> HashMap<String, String> {
    let mut props = HashMap::new();
    if let Some(pp) = parent_props {
        for (k, v) in pp {
            props.insert(k.clone(), v.clone());
        }
    }

    for (k, v) in &pom.properties {
        props.insert(k.clone(), v.clone());
    }

    props.insert("project.groupId".to_string(), coord.group.clone());
    props.insert("pom.groupId".to_string(), coord.group.clone());
    props.insert("project.artifactId".to_string(), coord.artifact.clone());
    props.insert("pom.artifactId".to_string(), coord.artifact.clone());
    props.insert("project.version".to_string(), coord.version.clone());
    props.insert("pom.version".to_string(), coord.version.clone());

    if let Some(parent) = &pom.parent {
        props.insert(
            "project.parent.groupId".to_string(),
            parent.group_id.clone(),
        );
        props.insert(
            "project.parent.artifactId".to_string(),
            parent.artifact_id.clone(),
        );
        props.insert("project.parent.version".to_string(), parent.version.clone());
    }

    props
}

fn local_name_string(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Extrai a versão com timestamp de um `maven-metadata.xml` de `-SNAPSHOT`.
pub fn parse_snapshot_version(xml: &str, snapshot_version: &str) -> Option<String> {
    let base = snapshot_version.strip_suffix("-SNAPSHOT")?;
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut stack: Vec<String> = Vec::new();
    let mut text_buf = String::new();
    let mut timestamp: Option<String> = None;
    let mut build_number: Option<String> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                stack.push(local_name_string(e.local_name().as_ref()));
                text_buf.clear();
            }
            Ok(Event::Text(e)) => {
                if let Ok(unescaped) = e.unescape() {
                    text_buf.push_str(&unescaped);
                }
            }
            Ok(Event::End(_)) => {
                let val = text_buf.trim().to_string();
                let path: Vec<&str> = stack.iter().map(String::as_str).collect();
                match path.as_slice() {
                    ["metadata", "versioning", "snapshot", "timestamp"] if !val.is_empty() => {
                        timestamp = Some(val);
                    }
                    ["metadata", "versioning", "snapshot", "buildNumber"] if !val.is_empty() => {
                        build_number = Some(val);
                    }
                    _ => {}
                }
                stack.pop();
                text_buf.clear();
            }
            Ok(Event::Eof) => break,
            Err(_) => return None,
            _ => {}
        }
    }

    match (timestamp, build_number) {
        (Some(ts), Some(bn)) => Some(format!("{base}-{ts}-{bn}")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pom_with_parent_properties_bom_and_exclusions() {
        let pom_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <parent>
    <groupId>com.example</groupId>
    <artifactId>parent-pom</artifactId>
    <version>1.0.0</version>
  </parent>
  <groupId>com.example</groupId>
  <artifactId>demo</artifactId>
  <version>1.2.3</version>
  <properties>
    <slf4j.version>2.0.16</slf4j.version>
  </properties>
  <dependencyManagement>
    <dependencies>
      <dependency>
        <groupId>org.junit</groupId>
        <artifactId>junit-bom</artifactId>
        <version>5.11.3</version>
        <type>pom</type>
        <scope>import</scope>
      </dependency>
    </dependencies>
  </dependencyManagement>
  <dependencies>
    <dependency>
      <groupId>org.slf4j</groupId>
      <artifactId>slf4j-api</artifactId>
      <version>${slf4j.version}</version>
      <exclusions>
        <exclusion>
          <groupId>commons-logging</groupId>
          <artifactId>commons-logging</artifactId>
        </exclusion>
      </exclusions>
    </dependency>
    <dependency>
      <groupId>org.junit.jupiter</groupId>
      <artifactId>junit-jupiter</artifactId>
      <scope>test</scope>
    </dependency>
  </dependencies>
</project>"#;

        let parsed = parse_pom(pom_xml, "demo.pom").unwrap();
        assert_eq!(parsed.parent.as_ref().unwrap().artifact_id, "parent-pom");
        assert_eq!(parsed.properties.get("slf4j.version").unwrap(), "2.0.16");
        assert_eq!(parsed.dependency_management.len(), 1);
        assert_eq!(parsed.dependency_management[0].scope.as_deref(), Some("import"));
        assert_eq!(parsed.dependencies.len(), 2);
        assert_eq!(parsed.dependencies[0].exclusions.len(), 1);

        let coord = MavenCoord::new("com.example", "demo", "1.2.3");
        let props = build_effective_properties(&coord, &parsed, None);
        assert_eq!(
            interpolate_properties("${slf4j.version}", &props),
            "2.0.16"
        );
        assert_eq!(
            interpolate_properties("${project.version}", &props),
            "1.2.3"
        );
    }

    #[test]
    fn parses_maven_metadata_release_and_fallback() {
        let xml = r#"<metadata>
  <groupId>org.slf4j</groupId>
  <artifactId>slf4j-api</artifactId>
  <versioning>
    <latest>2.0.16</latest>
    <release>2.0.16</release>
    <versions>
      <version>2.0.15</version>
      <version>2.0.16</version>
    </versions>
  </versioning>
</metadata>"#;
        assert_eq!(
            parse_maven_metadata(xml, "meta").unwrap().as_deref(),
            Some("2.0.16")
        );
    }

    #[test]
    fn parses_snapshot_metadata_timestamp_and_build_number() {
        let xml = r#"
        <metadata>
          <versioning>
            <snapshot>
              <timestamp>20250101.120000</timestamp>
              <buildNumber>3</buildNumber>
            </snapshot>
          </versioning>
        </metadata>
        "#;
        assert_eq!(
            parse_snapshot_version(xml, "1.2.3-SNAPSHOT").as_deref(),
            Some("1.2.3-20250101.120000-3")
        );
    }
}
