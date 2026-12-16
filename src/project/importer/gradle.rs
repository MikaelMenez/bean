use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use crate::error::BeanError;
use crate::project::importer::{
    ExtractedProject, dir_name_fallback, is_maven_central_url, normalize_java_version,
};
use crate::project::manifest::{DependencySpec, Manifest, ProjectConfig, ToolchainConfig};

pub(crate) fn import_gradle(root: &Path, is_kts: bool) -> Result<ExtractedProject, BeanError> {
    let build_file = if is_kts {
        "build.gradle.kts"
    } else {
        "build.gradle"
    };
    let settings_file = if is_kts {
        "settings.gradle.kts"
    } else {
        "settings.gradle"
    };

    let build_content = fs::read_to_string(root.join(build_file)).map_err(BeanError::Io)?;
    let settings_content = fs::read_to_string(root.join(settings_file)).ok();

    let mut warnings = Vec::new();
    let mut unmigrated_items = Vec::new();
    let mut commented_dependencies = Vec::new();

    let mut name = dir_name_fallback(root);
    if let Some(settings) = &settings_content {
        if let Some(parsed_name) = parse_root_project_name(settings) {
            name = parsed_name;
        }
        let include_count = count_settings_includes(settings);
        if include_count > 1 {
            warnings.push(format!(
                "Projeto Gradle multi-módulo detectado em {settings_file} ({include_count} módulos incluídos). O bean ainda não suporta workspaces multi-módulo nativamente; apenas os metadados da raiz foram importados."
            ));
        }
    }

    let catalog = load_version_catalog(root, &mut warnings);

    let cleaned = strip_comments(&build_content);
    let vars = extract_variables(&cleaned);

    let group = extract_assignment(&cleaned, "group").map(|v| interpolate_gradle(&v, &vars));
    let version = extract_assignment(&cleaned, "version")
        .map(|v| interpolate_gradle(&v, &vars))
        .unwrap_or_else(|| "0.1.0".to_string());

    let main_class = extract_main_class(&cleaned);

    if cleaned.contains("sourceSets") {
        warnings.push(format!(
            "Bloco `sourceSets` detectado em {build_file}; verifique se há diretórios fora do padrão que precisem de ajuste em [build]."
        ));
    }

    let jdk = detect_gradle_jdk(&cleaned);
    let kotlin = detect_gradle_kotlin(&cleaned);
    let spring_boot = detect_gradle_spring_boot(&cleaned);

    let mut repositories = BTreeMap::new();
    if let Some(repos_block) = extract_brace_block(&cleaned, "repositories") {
        parse_repositories_block(&repos_block, &mut repositories);
    }

    let mut dependencies = BTreeMap::new();
    let mut dev_dependencies = BTreeMap::new();

    if let Some(deps_block) = extract_brace_block(&cleaned, "dependencies") {
        parse_dependencies_block(
            &deps_block,
            &vars,
            &catalog,
            kotlin.as_deref(),
            spring_boot.as_deref(),
            &mut dependencies,
            &mut dev_dependencies,
            &mut unmigrated_items,
            &mut commented_dependencies,
        );
    }

    let scala = detect_gradle_scala(&cleaned, &dependencies);
    let groovy = detect_gradle_groovy(&cleaned, &dependencies);

    let toolchain = ToolchainConfig {
        jdk,
        kotlin,
        scala,
        clojure: None,
        groovy,
    };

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
        repositories,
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

fn load_version_catalog(root: &Path, warnings: &mut Vec<String>) -> HashMap<String, (String, String)> {
    let mut map = HashMap::new();
    let catalog_path = root.join("gradle/libs.versions.toml");
    if !catalog_path.is_file() {
        return map;
    }

    let content = match fs::read_to_string(&catalog_path) {
        Ok(c) => c,
        Err(e) => {
            warnings.push(format!("Não foi possível ler gradle/libs.versions.toml: {e}"));
            return map;
        }
    };

    let parsed: toml::Value = match toml::from_str(&content) {
        Ok(v) => v,
        Err(e) => {
            warnings.push(format!("Falha ao parsear gradle/libs.versions.toml: {e}"));
            return map;
        }
    };

    let mut versions = HashMap::new();
    if let Some(vers_table) = parsed.get("versions").and_then(|v| v.as_table()) {
        for (k, v) in vers_table {
            if let Some(s) = v.as_str() {
                versions.insert(k.clone(), s.to_string());
            }
        }
    }

    if let Some(libs_table) = parsed.get("libraries").and_then(|v| v.as_table()) {
        for (alias, entry) in libs_table {
            let normalized_alias = format!("libs.{}", alias.replace(['-', '_'], "."));
            if let Some(s) = entry.as_str() {
                let parts: Vec<&str> = s.split(':').collect();
                if parts.len() == 3 {
                    map.insert(
                        normalized_alias,
                        (format!("{}:{}", parts[0], parts[1]), parts[2].to_string()),
                    );
                }
            } else if let Some(tbl) = entry.as_table() {
                let coord = if let Some(module) = tbl.get("module").and_then(|v| v.as_str()) {
                    Some(module.to_string())
                } else if let (Some(g), Some(n)) = (
                    tbl.get("group").and_then(|v| v.as_str()),
                    tbl.get("name").and_then(|v| v.as_str()),
                ) {
                    Some(format!("{g}:{n}"))
                } else {
                    None
                };

                let ver = if let Some(v_str) = tbl.get("version").and_then(|v| v.as_str()) {
                    Some(v_str.to_string())
                } else if let Some(v_ref) = tbl
                    .get("version")
                    .and_then(|v| v.as_table())
                    .and_then(|t| t.get("ref"))
                    .and_then(|v| v.as_str())
                {
                    versions.get(v_ref).cloned()
                } else {
                    None
                };

                if let (Some(c), Some(v)) = (coord, ver) {
                    map.insert(normalized_alias, (c, v));
                }
            }
        }
    }

    map
}

fn parse_root_project_name(settings: &str) -> Option<String> {
    let cleaned = strip_comments(settings);
    for line in cleaned.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("rootProject.name") {
            let rest = rest.trim_start();
            if let Some(val_part) = rest.strip_prefix('=') {
                if let Some(s) = extract_quoted(val_part.trim()) {
                    return Some(s);
                }
            }
        }
    }
    None
}

fn count_settings_includes(settings: &str) -> usize {
    let cleaned = strip_comments(settings);
    let mut count = 0usize;
    for line in cleaned.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("include(") || trimmed.starts_with("include ") {
            let inner = trimmed
                .trim_start_matches("include")
                .trim()
                .trim_start_matches('(')
                .trim_end_matches(')');
            let parts = inner.split(',').filter(|s| !s.trim().is_empty()).count();
            count += parts.max(1);
        }
    }
    count
}

fn strip_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut in_double = false;
    let mut in_single = false;

    while i < chars.len() {
        let c = chars[i];
        if in_double {
            out.push(c);
            if c == '\\' && i + 1 < chars.len() {
                i += 1;
                out.push(chars[i]);
            } else if c == '"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if in_single {
            out.push(c);
            if c == '\\' && i + 1 < chars.len() {
                i += 1;
                out.push(chars[i]);
            } else if c == '\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }

        if c == '"' {
            in_double = true;
            out.push(c);
            i += 1;
        } else if c == '\'' {
            in_single = true;
            out.push(c);
            i += 1;
        } else if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

fn extract_variables(content: &str) -> HashMap<String, String> {
    let mut vars = HashMap::new();
    for line in content.lines() {
        let t = line.trim();
        for kw in ["val ", "var ", "def "] {
            if let Some(rest) = t.strip_prefix(kw) {
                if let Some((name, val)) = rest.split_once('=') {
                    let key = name.trim().to_string();
                    if let Some(q) = extract_quoted(val.trim()) {
                        vars.insert(key, q);
                    }
                }
            }
        }
        if let Some(eq_idx) = t.find('=') {
            let lhs = t[..eq_idx].trim();
            let rhs = t[eq_idx + 1..].trim();
            if !lhs.contains(' ')
                && !lhs.contains('.')
                && !matches!(lhs, "group" | "version" | "mainClass" | "mainClassName")
            {
                if let Some(q) = extract_quoted(rhs) {
                    vars.insert(lhs.to_string(), q);
                }
            }
        }
    }
    vars
}

fn extract_assignment(content: &str, key: &str) -> Option<String> {
    for line in content.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix(key) {
            let rest = rest.trim_start();
            if let Some(val_part) = rest.strip_prefix('=') {
                if let Some(q) = extract_quoted(val_part.trim()) {
                    return Some(q);
                }
            }
        }
    }
    None
}

fn extract_main_class(content: &str) -> Option<String> {
    for line in content.lines() {
        let t = line.trim();
        if let Some(idx) = t.find("mainClass.set(") {
            let rest = &t[idx + "mainClass.set(".len()..];
            if let Some(q) = extract_quoted(rest) {
                return Some(q);
            }
        }
        if let Some(rest) = t.strip_prefix("mainClassName") {
            if let Some(val) = rest.trim_start().strip_prefix('=') {
                if let Some(q) = extract_quoted(val.trim()) {
                    return Some(q);
                }
            }
        }
        if let Some(rest) = t.strip_prefix("mainClass") {
            if let Some(val) = rest.trim_start().strip_prefix('=') {
                if let Some(q) = extract_quoted(val.trim()) {
                    return Some(q);
                }
            }
        }
    }
    None
}

fn detect_gradle_jdk(content: &str) -> Option<String> {
    for marker in ["JavaLanguageVersion.of(", "jvmToolchain("] {
        if let Some(idx) = content.find(marker) {
            let rest = &content[idx + marker.len()..];
            if let Some(end) = rest.find(')') {
                let raw = rest[..end].trim();
                if let Some(jdk) = normalize_java_version(raw) {
                    return Some(jdk);
                }
            }
        }
    }

    for key in ["sourceCompatibility", "targetCompatibility"] {
        for line in content.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix(key) {
                if let Some(val) = rest.trim_start().strip_prefix('=') {
                    let raw = val.trim().trim_start_matches("JavaVersion.");
                    if let Some(jdk) = normalize_java_version(raw) {
                        return Some(jdk);
                    }
                }
            }
        }
    }
    None
}

fn detect_gradle_kotlin(content: &str) -> Option<String> {
    for line in content.lines() {
        let t = line.trim();
        if (t.contains("kotlin(\"jvm\")") || t.contains("org.jetbrains.kotlin.jvm"))
            && t.contains("version")
        {
            if let Some(idx) = t.find("version") {
                let rest = t[idx + "version".len()..].trim();
                if let Some(v) = extract_quoted(rest) {
                    return Some(v);
                }
            }
        }
    }
    None
}

fn detect_gradle_spring_boot(content: &str) -> Option<String> {
    for line in content.lines() {
        let t = line.trim();
        if t.contains("org.springframework.boot") && t.contains("version") {
            if let Some(idx) = t.find("version") {
                let rest = t[idx + "version".len()..].trim();
                if let Some(v) = extract_quoted(rest) {
                    return Some(v);
                }
            }
        }
    }
    None
}

fn infer_managed_version<'a>(
    group: &str,
    kotlin_version: Option<&'a str>,
    spring_boot_version: Option<&'a str>,
) -> Option<&'a str> {
    match group {
        "org.springframework.boot" => spring_boot_version,
        "org.jetbrains.kotlin" => kotlin_version,
        _ => None,
    }
}

fn detect_gradle_scala(content: &str, deps: &BTreeMap<String, DependencySpec>) -> Option<String> {
    for (coord, spec) in deps {
        if coord.starts_with("org.scala-lang:scala-library")
            || coord.starts_with("org.scala-lang:scala3-library_3")
        {
            return Some(spec.version().to_string());
        }
    }
    if content.contains("id(\"scala\")") || content.contains("id 'scala'") {
        return Some("3".to_string());
    }
    None
}

fn detect_gradle_groovy(content: &str, deps: &BTreeMap<String, DependencySpec>) -> Option<String> {
    for (coord, spec) in deps {
        if coord == "org.apache.groovy:groovy" || coord == "org.codehaus.groovy:groovy-all" {
            return Some(spec.version().to_string());
        }
    }
    if content.contains("id(\"groovy\")") || content.contains("id 'groovy'") {
        return Some("4".to_string());
    }
    None
}

fn extract_brace_block(content: &str, name: &str) -> Option<String> {
    let mut search_from = 0;
    while let Some(rel_idx) = content[search_from..].find(name) {
        let idx = search_from + rel_idx;
        let before_ok = idx == 0
            || !content.as_bytes()[idx - 1].is_ascii_alphanumeric();
        let after = &content[idx + name.len()..];
        let trimmed_after = after.trim_start();
        if before_ok && trimmed_after.starts_with('{') {
            let open_offset = content.len() - trimmed_after.len();
            let mut depth = 0usize;
            for (i, ch) in content[open_offset..].char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(content[open_offset + 1..open_offset + i].to_string());
                        }
                    }
                    _ => {}
                }
            }
        }
        search_from = idx + name.len();
    }
    None
}

fn parse_repositories_block(block: &str, repositories: &mut BTreeMap<String, String>) {
    for line in block.lines() {
        let t = line.trim();
        if t.contains("google()") {
            repositories.insert(
                "google".to_string(),
                "https://dl.google.com/dl/android/maven2/".to_string(),
            );
        }
        if t.contains("mavenCentral()") {
            continue;
        }
        if t.contains("url") {
            if let Some(url) = extract_quoted(t) {
                if !is_maven_central_url(&url) && url.starts_with("http") {
                    let key = if url.contains("jitpack.io") {
                        "jitpack".to_string()
                    } else {
                        format!("maven-{}", repositories.len() + 1)
                    };
                    repositories.insert(key, url);
                }
            }
        }
    }
}

fn parse_dependencies_block(
    block: &str,
    vars: &HashMap<String, String>,
    catalog: &HashMap<String, (String, String)>,
    kotlin_version: Option<&str>,
    spring_boot_version: Option<&str>,
    dependencies: &mut BTreeMap<String, DependencySpec>,
    dev_dependencies: &mut BTreeMap<String, DependencySpec>,
    unmigrated_items: &mut Vec<String>,
    commented_dependencies: &mut Vec<String>,
) {
    let compile_configs = ["implementation", "api", "compileOnly", "runtimeOnly"];
    let test_configs = ["testImplementation", "testRuntimeOnly", "testCompileOnly"];

    for line in block.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }

        let (is_test, rest) = if let Some(r) = strip_config(t, &test_configs) {
            (true, r)
        } else if let Some(r) = strip_config(t, &compile_configs) {
            (false, r)
        } else {
            continue;
        };

        let target = if is_test {
            &mut *dev_dependencies
        } else {
            &mut *dependencies
        };

        let inner = rest.trim().trim_start_matches('(').trim_end_matches(')').trim();

        if inner.starts_with("libs.") {
            let key = inner.split_whitespace().next().unwrap_or(inner);
            if let Some((coord, ver)) = catalog.get(key) {
                target.insert(coord.clone(), DependencySpec::Simple(ver.clone()));
            } else {
                unmigrated_items.push(format!("Referência de catalog não resolvida: {key}"));
                commented_dependencies.push(format!("# {key} (não encontrado em libs.versions.toml)"));
            }
            continue;
        }

        if inner.contains("group") && inner.contains("name") {
            if let (Some(g), Some(a), v_opt) = (
                extract_map_field(inner, "group"),
                extract_map_field(inner, "name"),
                extract_map_field(inner, "version"),
            ) {
                let g = interpolate_gradle(&g, vars);
                let a = interpolate_gradle(&a, vars);
                if let Some(v) = v_opt {
                    let v = interpolate_gradle(&v, vars);
                    target.insert(format!("{g}:{a}"), DependencySpec::Simple(v));
                } else if let Some(v) =
                    infer_managed_version(&g, kotlin_version, spring_boot_version)
                {
                    target.insert(format!("{g}:{a}"), DependencySpec::Simple(v.to_string()));
                } else {
                    unmigrated_items.push(format!("Dependência sem versão: {g}:{a}"));
                }
                continue;
            }
        }

        if let Some(coord_raw) = extract_quoted(inner) {
            let coord = interpolate_gradle(&coord_raw, vars);
            let parts: Vec<&str> = coord.split(':').collect();
            if parts.len() >= 3 {
                let ga = format!("{}:{}", parts[0], parts[1]);
                let ver = parts[2].to_string();
                if ver.contains('$') {
                    unmigrated_items.push(format!("Dependência com variável não resolvida: {coord}"));
                    commented_dependencies.push(format!("{ga} = \"{ver}\" # variável não resolvida"));
                } else {
                    target.insert(ga, DependencySpec::Simple(ver));
                }
            } else if parts.len() == 2 {
                if let Some(v) =
                    infer_managed_version(parts[0], kotlin_version, spring_boot_version)
                {
                    target.insert(coord, DependencySpec::Simple(v.to_string()));
                } else {
                    unmigrated_items.push(format!("Dependência sem versão explícita: {coord}"));
                }
            }
        }
    }
}

fn strip_config<'a>(line: &'a str, configs: &[&str]) -> Option<&'a str> {
    for cfg in configs {
        if let Some(rest) = line.strip_prefix(cfg) {
            if rest.starts_with('(') || rest.starts_with(' ') || rest.starts_with('\t') {
                return Some(rest);
            }
        }
    }
    None
}

fn extract_map_field(input: &str, field: &str) -> Option<String> {
    for sep in [":", "="] {
        let pattern = format!("{field}{sep}");
        if let Some(idx) = input.find(&pattern) {
            let rest = input[idx + pattern.len()..].trim();
            return extract_quoted(rest);
        }
        let pattern_spaced = format!("{field} {sep}");
        if let Some(idx) = input.find(&pattern_spaced) {
            let rest = input[idx + pattern_spaced.len()..].trim();
            return extract_quoted(rest);
        }
    }
    None
}

fn extract_quoted(input: &str) -> Option<String> {
    let mut chars = input.char_indices();
    let mut quote_char = None;
    let mut start_idx = 0;

    for (i, c) in &mut chars {
        if c == '"' || c == '\'' {
            quote_char = Some(c);
            start_idx = i + 1;
            break;
        }
    }

    let q = quote_char?;
    for (i, c) in chars {
        if c == q {
            return Some(input[start_idx..i].to_string());
        }
    }
    None
}

fn interpolate_gradle(input: &str, vars: &HashMap<String, String>) -> String {
    let mut out = input.to_string();
    for (k, v) in vars {
        out = out.replace(&format!("${{{k}}}"), v);
        out = out.replace(&format!("${k}"), v);
    }
    out
}
