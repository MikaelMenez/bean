use std::env::consts::{ARCH, OS};
use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::BeanError;

/// Metadados de plataforma detectados em tempo de execução para o host atual.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Platform {
    pub operating_system: String,
    pub architecture: String,
    pub lib_c_type: String,
    pub archive_type: String,
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}/{} ({}, {})",
            self.operating_system, self.architecture, self.lib_c_type, self.archive_type
        )
    }
}

/// Detecta sistema operacional, arquitetura, tipo de libc e formato de pacote em runtime.
pub fn detect_platform() -> Result<Platform, BeanError> {
    detect_platform_with(OS, ARCH, Path::new("/"))
}

/// Implementação parametrizada da detecção de plataforma para facilitar testes unitários.
pub fn detect_platform_with(
    os: &str,
    arch: &str,
    root_fs: &Path,
) -> Result<Platform, BeanError> {
    let (operating_system, archive_type) = match os {
        "linux" => ("linux", "tar.gz"),
        "macos" => ("macos", "tar.gz"),
        "windows" => ("windows", "zip"),
        other => return Err(BeanError::UnsupportedOs(other.to_string())),
    };

    let architecture = match arch {
        "x86_64" => "x64",
        "aarch64" => "aarch64",
        other => return Err(BeanError::UnsupportedArch(other.to_string())),
    };

    let lib_c_type = match operating_system {
        "linux" => detect_linux_libc(root_fs),
        "macos" => "libc".to_string(),
        "windows" => "c_std_lib".to_string(),
        _ => unreachable!(),
    };

    Ok(Platform {
        operating_system: operating_system.to_string(),
        architecture: architecture.to_string(),
        lib_c_type,
        archive_type: archive_type.to_string(),
    })
}

fn detect_linux_libc(root_fs: &Path) -> String {
    let glibc_linkers = [
        "lib64/ld-linux-x86-64.so.2",
        "lib/x86_64-linux-gnu/ld-linux-x86-64.so.2",
        "lib/ld-linux-aarch64.so.1",
    ];

    if glibc_linkers.iter().any(|rel| root_fs.join(rel).exists()) {
        return "glibc".to_string();
    }

    if root_fs.join("etc/alpine-release").exists() || has_musl_linker(&root_fs.join("lib")) {
        return "musl".to_string();
    }

    // Fallback conservador quando os caminhos padrão não existem em ambientes customizados.
    "glibc".to_string()
}

fn has_musl_linker(lib_dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(lib_dir) else {
        return false;
    };

    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        name.starts_with("ld-musl-") && name.ends_with(".so.1")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn detects_linux_glibc_when_linker_exists() {
        let tmp = tempdir().unwrap();
        let linker = tmp.path().join("lib64/ld-linux-x86-64.so.2");
        fs::create_dir_all(linker.parent().unwrap()).unwrap();
        fs::write(&linker, b"").unwrap();

        let plat = detect_platform_with("linux", "x86_64", tmp.path()).unwrap();
        assert_eq!(plat.operating_system, "linux");
        assert_eq!(plat.architecture, "x64");
        assert_eq!(plat.lib_c_type, "glibc");
        assert_eq!(plat.archive_type, "tar.gz");
    }

    #[test]
    fn detects_linux_musl_on_alpine() {
        let tmp = tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("etc")).unwrap();
        fs::write(tmp.path().join("etc/alpine-release"), b"3.20\n").unwrap();

        let plat = detect_platform_with("linux", "aarch64", tmp.path()).unwrap();
        assert_eq!(plat.operating_system, "linux");
        assert_eq!(plat.architecture, "aarch64");
        assert_eq!(plat.lib_c_type, "musl");
        assert_eq!(plat.archive_type, "tar.gz");
    }

    #[test]
    fn detects_macos_and_windows_platforms() {
        let tmp = tempdir().unwrap();
        let mac = detect_platform_with("macos", "aarch64", tmp.path()).unwrap();
        assert_eq!(mac.operating_system, "macos");
        assert_eq!(mac.lib_c_type, "libc");
        assert_eq!(mac.archive_type, "tar.gz");

        let win = detect_platform_with("windows", "x86_64", tmp.path()).unwrap();
        assert_eq!(win.operating_system, "windows");
        assert_eq!(win.architecture, "x64");
        assert_eq!(win.lib_c_type, "c_std_lib");
        assert_eq!(win.archive_type, "zip");
    }
}
