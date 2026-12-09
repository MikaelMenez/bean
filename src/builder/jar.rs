use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use indicatif::{ProgressBar, ProgressStyle};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::error::BeanError;

static JAR_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Empacota `classes_dir` em um Thin JAR (`target/<nome>-<versao>.jar`).
pub fn package_thin_jar(
    classes_dir: &Path,
    output_jar: &Path,
    main_class: Option<&str>,
    classpath_jars: &[PathBuf],
) -> Result<(), BeanError> {
    let manifest = build_manifest_bytes(main_class, Some(classpath_jars));

    let parent = output_jar
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(BeanError::Io)?;
    let tmp_path = temp_jar_path(parent, output_jar);

    let res: Result<(), BeanError> = (|| {
        let file = File::create(&tmp_path).map_err(BeanError::Io)?;
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        let mut seen = HashSet::new();
        write_manifest_entry(&mut zip, opts, &manifest, &mut seen, output_jar)?;
        write_classes_dir_to_zip(classes_dir, &mut zip, opts, &mut seen, None, output_jar)?;

        zip.finish().map_err(|e| BeanError::ZipPackage {
            context: output_jar.display().to_string(),
            message: e.to_string(),
        })?;
        Ok(())
    })();

    if let Err(err) = res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, output_jar) {
        let _ = fs::remove_file(&tmp_path);
        return Err(BeanError::Io(err));
    }
    Ok(())
}

/// Empacota `classes_dir` + todos os `.jar` de produção em um Fat JAR (`target/<nome>-<versao>-all.jar`).
/// Descarta assinaturas (`META-INF/*.SF`, `.DSA`, `.RSA`) e mescla `META-INF/services/*`.
pub fn package_fat_jar(
    classes_dir: &Path,
    dependency_jars: &[PathBuf],
    output_jar: &Path,
    main_class: Option<&str>,
) -> Result<(), BeanError> {
    let manifest = build_manifest_bytes(main_class, None);

    let parent = output_jar
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(BeanError::Io)?;
    let tmp_path = temp_jar_path(parent, output_jar);

    let pb = if dependency_jars.is_empty() {
        None
    } else {
        let bar = ProgressBar::new(dependency_jars.len() as u64);
        bar.set_style(
            ProgressStyle::with_template(
                "{spinner:.green} {msg} [{wide_bar:.cyan/blue}] {pos}/{len} JARs",
            )
            .unwrap_or_else(|_| ProgressStyle::default_bar())
            .progress_chars("=> "),
        );
        bar.set_message("Empacotando Fat JAR");
        Some(bar)
    };

    let res: Result<(), BeanError> = (|| {
        let file = File::create(&tmp_path).map_err(BeanError::Io)?;
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        let mut seen = HashSet::new();
        let mut services: BTreeMap<String, Vec<String>> = BTreeMap::new();

        write_manifest_entry(&mut zip, opts, &manifest, &mut seen, output_jar)?;
        write_classes_dir_to_zip(
            classes_dir,
            &mut zip,
            opts,
            &mut seen,
            Some(&mut services),
            output_jar,
        )?;

        for jar_path in dependency_jars {
            merge_dependency_jar(jar_path, &mut zip, opts, &mut seen, &mut services, output_jar)?;
            if let Some(ref bar) = pb {
                bar.inc(1);
            }
        }

        // Grava todos os Service Providers mesclados (`META-INF/services/*`) deduplicados.
        for (service_name, providers) in services {
            if !seen.insert(service_name.clone()) {
                continue;
            }
            let joined = if providers.is_empty() {
                String::new()
            } else {
                format!("{}\n", providers.join("\n"))
            };
            zip.start_file(&service_name, opts)
                .map_err(|e| BeanError::ZipPackage {
                    context: output_jar.display().to_string(),
                    message: e.to_string(),
                })?;
            zip.write_all(joined.as_bytes()).map_err(BeanError::Io)?;
        }

        zip.finish().map_err(|e| BeanError::ZipPackage {
            context: output_jar.display().to_string(),
            message: e.to_string(),
        })?;
        Ok(())
    })();

    if let Some(bar) = pb {
        bar.finish_and_clear();
    }

    if let Err(err) = res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, output_jar) {
        let _ = fs::remove_file(&tmp_path);
        return Err(BeanError::Io(err));
    }
    Ok(())
}

fn merge_dependency_jar(
    jar_path: &Path,
    zip: &mut ZipWriter<File>,
    opts: SimpleFileOptions,
    seen: &mut HashSet<String>,
    services: &mut BTreeMap<String, Vec<String>>,
    output_jar: &Path,
) -> Result<(), BeanError> {
    if !jar_path.is_file() {
        return Err(BeanError::JarNotFound(jar_path.to_path_buf()));
    }
    // Abertura estritamente somente-leitura para evitar file-locks no Windows.
    let jar_file = File::open(jar_path).map_err(BeanError::Io)?;
    let mut archive = ZipArchive::new(jar_file).map_err(|e| BeanError::ZipPackage {
        context: jar_path.display().to_string(),
        message: e.to_string(),
    })?;

    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).map_err(|e| BeanError::ZipPackage {
            context: jar_path.display().to_string(),
            message: e.to_string(),
        })?;
        if entry.is_dir() {
            continue;
        }
        let norm_name = normalize_zip_entry_name(entry.name());
        if norm_name.is_empty() || should_skip_fat_jar_entry(&norm_name) {
            continue;
        }

        if is_service_provider_entry(&norm_name) {
            let mut text = String::new();
            entry.read_to_string(&mut text).map_err(BeanError::Io)?;
            merge_service_lines(services.entry(norm_name).or_default(), &text);
            continue;
        }

        if !seen.insert(norm_name.clone()) {
            continue;
        }

        zip.start_file(&norm_name, opts)
            .map_err(|e| BeanError::ZipPackage {
                context: output_jar.display().to_string(),
                message: e.to_string(),
            })?;
        std::io::copy(&mut entry, zip).map_err(BeanError::Io)?;
    }
    Ok(())
}

fn write_classes_dir_to_zip(
    classes_dir: &Path,
    zip: &mut ZipWriter<File>,
    opts: SimpleFileOptions,
    seen: &mut HashSet<String>,
    mut services: Option<&mut BTreeMap<String, Vec<String>>>,
    output_jar: &Path,
) -> Result<(), BeanError> {
    if !classes_dir.is_dir() {
        return Ok(());
    }
    let mut files = Vec::new();
    collect_files_sorted(classes_dir, &mut files)?;

    for abs_path in files {
        let rel = abs_path.strip_prefix(classes_dir).unwrap_or(&abs_path);
        let entry_name = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let norm_name = normalize_zip_entry_name(&entry_name);
        if norm_name.is_empty() || norm_name.eq_ignore_ascii_case("META-INF/MANIFEST.MF") {
            continue;
        }

        if let Some(svc_map) = services.as_deref_mut()
            && is_service_provider_entry(&norm_name)
        {
            let text = fs::read_to_string(&abs_path).map_err(BeanError::Io)?;
            merge_service_lines(svc_map.entry(norm_name).or_default(), &text);
            continue;
        }

        if !seen.insert(norm_name.clone()) {
            continue;
        }

        zip.start_file(&norm_name, opts)
            .map_err(|e| BeanError::ZipPackage {
                context: output_jar.display().to_string(),
                message: e.to_string(),
            })?;
        let mut src = File::open(&abs_path).map_err(BeanError::Io)?;
        std::io::copy(&mut src, zip).map_err(BeanError::Io)?;
    }

    Ok(())
}

fn write_manifest_entry(
    zip: &mut ZipWriter<File>,
    opts: SimpleFileOptions,
    manifest_bytes: &[u8],
    seen: &mut HashSet<String>,
    output_jar: &Path,
) -> Result<(), BeanError> {
    let key = "META-INF/MANIFEST.MF".to_string();
    seen.insert(key.clone());
    zip.start_file(&key, opts)
        .map_err(|e| BeanError::ZipPackage {
            context: output_jar.display().to_string(),
            message: e.to_string(),
        })?;
    zip.write_all(manifest_bytes).map_err(BeanError::Io)?;
    Ok(())
}

fn build_manifest_bytes(
    main_class: Option<&str>,
    classpath_jars: Option<&[PathBuf]>,
) -> Vec<u8> {
    let mut out = String::from("Manifest-Version: 1.0\r\nCreated-By: bean\r\n");
    if let Some(mc) = main_class.filter(|s| !s.trim().is_empty()) {
        out.push_str(&format_manifest_header("Main-Class", mc.trim()));
    }
    if let Some(jars) = classpath_jars
        && !jars.is_empty()
    {
        let cp_val = jars
            .iter()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect::<Vec<_>>()
            .join(" ");
        out.push_str(&format_manifest_header("Class-Path", &cp_val));
    }
    out.into_bytes()
}

/// Formata um cabeçalho de `MANIFEST.MF` respeitando o limite de 72 bytes por linha da especificação JAR.
fn format_manifest_header(name: &str, value: &str) -> String {
    let full = format!("{name}: {value}");
    if full.len() <= 72 {
        return format!("{full}\r\n");
    }
    let mut out = String::new();
    let bytes = full.as_bytes();
    let mut offset = 0usize;
    let first_chunk = split_utf8_at_max_bytes(&full, 70);
    out.push_str(first_chunk);
    out.push_str("\r\n");
    offset += first_chunk.len();

    while offset < bytes.len() {
        let rest = &full[offset..];
        let chunk = split_utf8_at_max_bytes(rest, 70);
        out.push(' ');
        out.push_str(chunk);
        out.push_str("\r\n");
        offset += chunk.len();
    }
    out
}

fn split_utf8_at_max_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn normalize_zip_entry_name(raw: &str) -> String {
    raw.replace('\\', "/").trim_start_matches('/').to_string()
}

fn should_skip_fat_jar_entry(norm_name: &str) -> bool {
    let upper = norm_name.to_ascii_uppercase();
    if upper == "META-INF/MANIFEST.MF" {
        return true;
    }
    if let Some(rest) = upper.strip_prefix("META-INF/")
        && !rest.contains('/')
        && (rest.ends_with(".SF")
            || rest.ends_with(".DSA")
            || rest.ends_with(".RSA")
            || rest.starts_with("SIG-"))
    {
        return true;
    }
    false
}

fn is_service_provider_entry(norm_name: &str) -> bool {
    let Some(rest) = norm_name.strip_prefix("META-INF/services/") else {
        return false;
    };
    !rest.is_empty() && !rest.contains('/')
}

fn merge_service_lines(existing: &mut Vec<String>, new_content: &str) {
    for raw_line in new_content.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if !existing.iter().any(|item| item == trimmed) {
            existing.push(trimmed.to_string());
        }
    }
}

fn collect_files_sorted(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), BeanError> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(BeanError::Io)?
        .filter_map(|e| e.ok().map(|de| de.path()))
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_files_sorted(&path, out)?;
        } else if path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

fn temp_jar_path(parent: &Path, output_jar: &Path) -> PathBuf {
    let seq = JAR_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let base = output_jar
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("artifact.jar");
    parent.join(format!(".{base}.tmp.{}.{seq}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn create_sample_jar(path: &Path, entries: &[(&str, &[u8])]) {
        let f = File::create(path).unwrap();
        let mut zip = ZipWriter::new(f);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, data) in entries {
            zip.start_file(*name, opts).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn fat_jar_strips_signatures_and_merges_service_providers() {
        let tmp = tempdir().unwrap();
        let classes = tmp.path().join("classes");
        fs::create_dir_all(classes.join("com").join("app")).unwrap();
        fs::create_dir_all(classes.join("META-INF").join("services")).unwrap();
        fs::write(classes.join("com").join("app").join("Main.class"), b"main-bytes").unwrap();
        fs::write(
            classes.join("META-INF").join("services").join("java.sql.Driver"),
            b"com.app.LocalDriver\n",
        )
        .unwrap();

        let dep1 = tmp.path().join("dep1.jar");
        create_sample_jar(
            &dep1,
            &[
                ("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\r\nMain-Class: old.Main\r\n"),
                ("META-INF/ECLIPSE_.SF", b"sig-sf"),
                ("META-INF/ECLIPSE_.RSA", b"sig-rsa"),
                ("META-INF/KEY.DSA", b"sig-dsa"),
                ("META-INF/services/java.sql.Driver", b"org.h2.Driver\ncom.app.LocalDriver\n"),
                ("org/h2/Driver.class", b"h2-driver"),
            ],
        );

        let dep2 = tmp.path().join("dep2.jar");
        create_sample_jar(
            &dep2,
            &[
                ("META-INF/services/java.sql.Driver", b"org.postgresql.Driver\norg.h2.Driver\n"),
                ("org/postgresql/Driver.class", b"pg-driver"),
            ],
        );

        let out_jar = tmp.path().join("app-0.1.0-all.jar");
        package_fat_jar(&classes, &[dep1, dep2], &out_jar, Some("com.app.Main")).unwrap();

        let reader = File::open(&out_jar).unwrap();
        let mut archive = ZipArchive::new(reader).unwrap();

        let names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().to_string())
            .collect();
        assert!(names.contains(&"com/app/Main.class".to_string()));
        assert!(names.contains(&"org/h2/Driver.class".to_string()));
        assert!(names.contains(&"org/postgresql/Driver.class".to_string()));
        assert!(!names.iter().any(|n| n.ends_with(".SF") || n.ends_with(".RSA") || n.ends_with(".DSA")));

        let mut manifest_txt = String::new();
        archive
            .by_name("META-INF/MANIFEST.MF")
            .unwrap()
            .read_to_string(&mut manifest_txt)
            .unwrap();
        assert!(manifest_txt.contains("Main-Class: com.app.Main"));
        assert!(!manifest_txt.contains("old.Main"));

        let mut svc_txt = String::new();
        archive
            .by_name("META-INF/services/java.sql.Driver")
            .unwrap()
            .read_to_string(&mut svc_txt)
            .unwrap();
        assert_eq!(
            svc_txt,
            "com.app.LocalDriver\norg.h2.Driver\norg.postgresql.Driver\n"
        );
    }
}
