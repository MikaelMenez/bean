pub mod importer;
pub mod manifest;
pub mod scaffold;

use crate::cli::{InitArgs, NewArgs};
use crate::config::BeanPaths;
use crate::error::BeanError;
use crate::project::scaffold::{create_new_project, init_existing_project};

#[allow(unused_imports)]
pub use manifest::{
    BuildConfig, DependencySpec, DetailedDependency, Manifest, ProjectConfig, ToolchainConfig,
    find_project_root,
};

/// Executa `bean new <NAME> [OPTIONS]`.
pub fn run_new(args: NewArgs) -> Result<(), BeanError> {
    let paths = BeanPaths::resolve()?;
    let cwd = std::env::current_dir().map_err(BeanError::Io)?;
    let res = create_new_project(&cwd, &args.name, &args.options, &paths)?;
    println!(
        "Projeto criado com sucesso em {} ({:?}).",
        res.root.display(),
        res.lang
    );
    Ok(())
}

/// Executa `bean init [OPTIONS]`.
pub fn run_init(args: InitArgs) -> Result<(), BeanError> {
    let paths = BeanPaths::resolve()?;
    let cwd = std::env::current_dir().map_err(BeanError::Io)?;
    let res = init_existing_project(&cwd, &args.options, &paths)?;
    if res.detected_existing {
        println!(
            "Bean.toml gerado em {} a partir do código-fonte existente.",
            res.root.display()
        );
    } else {
        println!(
            "Projeto inicializado com sucesso em {} ({:?}).",
            res.root.display(),
            res.lang
        );
    }
    Ok(())
}
