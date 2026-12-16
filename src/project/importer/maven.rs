use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use quick_xml::Reader;
use quick_xml::events::Event;

use crate::deps::pom::{ParsedPom, parse_pom};
use crate::error::BeanError;
use crate::project::importer::{
    ExtractedProject, dir_name_fallback, is_maven_central_url, normalize_java_version,
};
use crate::project::manifest::{DependencySpec, Manifest, ProjectConfig, ToolchainConfig};

#[derive(Debug, Default)]
struct MavenExtras {
    repositories: BTreeMap<String, String>,
    modules: Vec<String>,
    source_directory: Option<String>,
    test_source_directory: Option<String>,
    main_class: Option<String>,
    has_kotlin_plugin: bool,
    has_scala_plugin: bool,
}

pub(crate) fn import_maven(root: &Path) -> Result<ExtractedProject, BeanError> {
    let pom_path = root.join("pom.xml");
    let xml = fs::read_to_string(&pom_path).map_err(BeanError::Io)?;
    let pom = parse_pom(&xml, "pom.xml")?;
    let extras = parse_maven_extras(&xml)?;

    let mut warnings = Vec::new();
    let mut unmigrated_items = Vec::new();
    let mut commented_dependencies = Vec::new();

    if !extras.modules.is_empty() {
        warnings.push(format!(
            "Projeto Maven multi-módulo detectado ({} módulos: {}). O bean ainda não suporta workspaces multi-módulo nativamente; apenas os metadados da raiz foram importados.",
            extras.modules.len(),
            extras.modules.join(", ")
        ));
    }

    if let Some(src) = &extras.source_directory {
        if src != "src/main/java" {
            warnings.push(format!(
                "Diretório de código customizado em pom.xml (<sourceDirectory>{src}</sourceDirectory>); ajuste [build].source_dirs manualmente se necessário."
            ));
        }
    }
    if let Some(test_src) = &extras.test_source_directory {
        if test_src != "src/test/java" {
            warnings.push(format!(
                "Diretório de testes customizado em pom.xml (<testSourceDirectory>{test_src}</testSourceDirectory>); ajuste [build].test_dirs manualmente se necessário."
            ));
        }
    }

    let name = pom
        .artifact_id
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dir_name_fallback(root));

    let group = pom
        .group_id
        .clone()
        .or_else(|| pom.parent.as_ref().map(|p| p.group_id.clone()))
        .filter(|s| !s.is_empty());

    let version = pom
        .version
        .clone()
        .or_else(|| pom.parent.as_ref().map(|p| p.version.clone()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "0.1.0".to_string());

    let mut props = pom.properties.clone();
    props.insert("project.version".to_string(), version.clone());
    if let Some(g) = &group {
        props.insert("project.groupId".to_string(), g.clone());
    }
    props.insert("project.artifactId".to_string(), name.clone());

    let main_class = pom
        .properties
        .get("exec.mainClass")
        .cloned()
        .or(extras.main_class.clone())
        .map(|v| interpolate(&v, &props));

    let jdk = detect_jdk(&pom, &props);
    let kotlin = detect_kotlin(&pom, &extras, &props);
    let scala = detect_scala(&pom, &extras, &props);

    let toolchain = ToolchainConfig {
        jdk,
        kotlin,
        scala,
        clojure: None,
        groovy: None,
    };

    let mut managed_versions: HashMap<(String, String), String> = HashMap::new();
    for m in &pom.dependency_management {
        if let Some(v) = &m.version {
            managed_versions.insert(
                (m.group_id.clone(), m.artifact_id.clone()),
                interpolate(v, &props),
            );
        }
    }

    let mut dependencies = BTreeMap::new();
    let mut dev_dependencies = BTreeMap::new();

    for dep in &pom.dependencies {
        let g = interpolate(&dep.group_id, &props);
        let a = interpolate(&dep.artifact_id, &props);
        let coord = match &dep.classifier {
            Some(c) if !c.is_empty() => format!("{g}:{a}:{}", interpolate(c, &props)),
            _ => format!("{g}:{a}"),
        };

        let resolved_version = dep
            .version
            .as_deref()
            .map(|v| interpolate(v, &props))
            .or_else(|| managed_versions.get(&(g.clone(), a.clone())).cloned());

        let scope = dep.scope.as_deref().unwrap_or("compile");

        match resolved_version {
            Some(ver) if !ver.contains("${") => match scope {
                "test" => {
                    dev_dependencies.insert(coord, DependencySpec::Simple(ver));
                }
                "provided" | "system" => {
                    let msg = format!("{coord} = \"{ver}\" # scope: {scope}");
                    warnings.push(format!(
                        "Dependência `{coord}` com scope `{scope}` não foi adicionada diretamente; listada como comentário em Bean.toml."
                    ));
                    unmigrated_items.push(format!("Dependência {scope}: {coord}:{ver}"));
                    commented_dependencies.push(msg);
                }
                _ => {
                    dependencies.insert(coord, DependencySpec::Simple(ver));
                }
            },
            Some(unresolved) => {
                unmigrated_items.push(format!(
                    "Dependência com versão não resolvida: {coord}:{unresolved}"
                ));
                commented_dependencies.push(format!("{coord} = \"{unresolved}\" # versão não resolvida"));
            }
            None => {
                unmigrated_items.push(format!(
                    "Dependência sem versão explícita (possivelmente gerenciada por BOM/parent): {coord}"
                ));
                commented_dependencies.push(format!("{coord} = \"?\" # versão gerenciada externamente"));
            }
        }
    }

    let manifest = Manifest {
        project: Some(ProjectConfig {
            name,
            version,
            description: None,
            group,
            main_class,
            license: None,
            authors: Vec::new(),
        }),
        toolchain,
        dependencies,
        dev_dependencies,
        repositories: extras.repositories,
        build: None,
        scripts: BTreeMap::new(),
    };

    Ok(ExtractedProject {
        manifest,
        warnings,
        unmigrated_items,
        commented_dependencies,
    })
}

fn detect_jdk(pom: &ParsedPom, props: &HashMap<String, String>) -> Option<String> {
    let keys = [
        "maven.compiler.release",
        "maven.compiler.source",
        "maven.compiler.target",
        "java.version",
    ];
    for key in keys {
        if let Some(raw) = props.get(key) {
            let val = interpolate(raw, props);
            if let Some(jdk) = normalize_java_version(&val) {
                return Some(jdk);
            }
        }
    }
    let _ = pom;
    None
}

fn detect_kotlin(
    pom: &ParsedPom,
    extras: &MavenExtras,
    props: &HashMap<String, String>,
) -> Option<String> {
    let stdlib_ver = pom
        .dependencies
        .iter()
        .find(|d| d.group_id == "org.jetbrains.kotlin" && d.artifact_id.starts_with("kotlin-stdlib"))
        .and_then(|d| d.version.as_deref())
        .map(|v| interpolate(v, props))
        .filter(|v| !v.contains("${"));

    if let Some(v) = stdlib_ver {
        return Some(v);
    }

    if extras.has_kotlin_plugin {
        if let Some(v) = props.get("kotlin.version") {
            let val = interpolate(v, props);
            if !val.contains("${") {
                return Some(val);
            }
        }
    }
    None
}

fn detect_scala(
    pom: &ParsedPom,
    extras: &MavenExtras,
    props: &HashMap<String, String>,
) -> Option<String> {
    let stdlib_ver = pom
        .dependencies
        .iter()
        .find(|d| {
            d.group_id == "org.scala-lang"
                && (d.artifact_id == "scala-library" || d.artifact_id == "scala3-library_3")
        })
        .and_then(|d| d.version.as_deref())
        .map(|v| interpolate(v, props))
        .filter(|v| !v.contains("${"));

    if let Some(v) = stdlib_ver {
        return Some(v);
    }

    if extras.has_scala_plugin {
        if let Some(v) = props.get("scala.version") {
            let val = interpolate(v, props);
            if !val.contains("${") {
                return Some(val);
            }
        }
    }
    None
}

fn interpolate(input: &str, props: &HashMap<String, String>) -> String {
    let mut result = input.to_string();
    for _ in 0..5 {
        let mut changed = false;
        let mut next = String::with_capacity(result.len());
        let mut rest = result.as_str();
        while let Some(start) = rest.find("${") {
            next.push_str(&rest[..start]);
            let after_start = &rest[start + 2..];
            if let Some(end) = after_start.find('}') {
                let key = &after_start[..end];
                if let Some(val) = props.get(key) {
                    next.push_str(val);
                    changed = true;
                } else {
                    next.push_str("${");
                    next.push_str(key);
                    next.push('}');
                }
                rest = &after_start[end + 1..];
            } else {
                next.push_str(&rest[start..]);
                rest = "";
                break;
            }
        }
        next.push_str(rest);
        result = next;
        if !changed {
            break;
        }
    }
    result
}

fn parse_maven_extras(xml: &str) -> Result<MavenExtras, BeanError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut extras = MavenExtras::default();
    let mut stack: Vec<String> = Vec::new();
    let mut text_buf = String::new();

    let mut repo_id = String::new();
    let mut repo_url = String::new();
    let mut plugin_artifact = String::new();
    let mut plugin_main_class: Option<String> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                text_buf.clear();
                if tag == "repository" && stack.as_slice() == ["project", "repositories"] {
                    repo_id.clear();
                    repo_url.clear();
                } else if tag == "plugin"
                    && (stack.as_slice() == ["project", "build", "plugins"]
                        || stack.as_slice() == ["project", "build", "pluginManagement", "plugins"])
                {
                    plugin_artifact.clear();
                    plugin_main_class = None;
                }
                stack.push(tag);
            }
            Ok(Event::Text(e)) => {
                if let Ok(t) = e.unescape() {
                    text_buf.push_str(&t);
                }
            }
            Ok(Event::End(e)) => {
                let tag = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                let txt = text_buf.trim().to_string();

                if stack.as_slice() == ["project", "modules", "module"] && !txt.is_empty() {
                    extras.modules.push(txt.clone());
                } else if stack.as_slice() == ["project", "build", "sourceDirectory"]
                    && !txt.is_empty()
                {
                    extras.source_directory = Some(txt.clone());
                } else if stack.as_slice() == ["project", "build", "testSourceDirectory"]
                    && !txt.is_empty()
                {
                    extras.test_source_directory = Some(txt.clone());
                } else if stack.as_slice() == ["project", "repositories", "repository", "id"] {
                    repo_id = txt.clone();
                } else if stack.as_slice() == ["project", "repositories", "repository", "url"] {
                    repo_url = txt.clone();
                } else if tag == "repository" && stack.as_slice() == ["project", "repositories", "repository"] {
                    if !repo_url.is_empty() && !is_maven_central_url(&repo_url) {
                        let key = if repo_id.is_empty() {
                            "custom".to_string()
                        } else {
                            repo_id.clone()
                        };
                        extras.repositories.insert(key, repo_url.clone());
                    }
                } else if tag == "artifactId"
                    && stack.ends_with(&["plugin".to_string(), "artifactId".to_string()])
                {
                    plugin_artifact = txt.clone();
                    if plugin_artifact == "kotlin-maven-plugin" {
                        extras.has_kotlin_plugin = true;
                    } else if plugin_artifact == "scala-maven-plugin" {
                        extras.has_scala_plugin = true;
                    }
                } else if tag == "mainClass"
                    && stack.contains(&"plugin".to_string())
                    && !txt.is_empty()
                {
                    plugin_main_class = Some(txt.clone());
                } else if tag == "plugin" {
                    if extras.main_class.is_none()
                        && matches!(
                            plugin_artifact.as_str(),
                            "maven-shade-plugin"
                                | "maven-jar-plugin"
                                | "exec-maven-plugin"
                                | "spring-boot-maven-plugin"
                        )
                    {
                        if let Some(mc) = plugin_main_class.take() {
                            extras.main_class = Some(mc);
                        }
                    }
                }

                stack.pop();
                text_buf.clear();
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(BeanError::XmlParse {
                    context: "pom.xml".to_string(),
                    message: e.to_string(),
                });
            }
            _ => {}
        }
    }

    Ok(extras)
}
