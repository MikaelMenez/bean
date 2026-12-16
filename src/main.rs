mod builder;
mod cli;
mod config;
mod deps;
mod error;
mod fs_util;
mod jdk;
mod platform;
mod project;
mod self_update;
mod tools;

use anyhow::Result;
use clap::Parser;

use crate::cli::{Cli, Commands};
use crate::error::BeanError;

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    let res: Result<()> = match cli.command {
        Commands::New(new_args) => project::run_new(new_args).map_err(Into::into),
        Commands::Init(init_args) => project::run_init(init_args).map_err(Into::into),
        Commands::Import { command } => project::importer::run_import_command(command)
            .await
            .map_err(Into::into),
        Commands::Add(add_args) => deps::run_add(add_args).await.map_err(Into::into),
        Commands::Remove(remove_args) => deps::run_remove(remove_args).await.map_err(Into::into),
        Commands::Sync(sync_args) => deps::run_sync(sync_args).await.map_err(Into::into),
        Commands::Update => deps::run_update().await.map_err(Into::into),
        Commands::Build(build_args) => builder::run_build(build_args).await.map_err(Into::into),
        Commands::Run(run_args) => builder::run_run(run_args).await.map_err(Into::into),
        Commands::Exec(exec_args) => builder::run_exec(exec_args).await.map_err(Into::into),
        Commands::Test(test_args) => builder::run_test(test_args).await.map_err(Into::into),
        Commands::Clean => builder::run_clean().map_err(Into::into),
        Commands::SelfUpdate(self_update_args) => {
            self_update::run(self_update_args).await.map_err(Into::into)
        }
        Commands::Jdk(jdk_args) => jdk::run(jdk_args.command).await.map_err(Into::into),
        Commands::Tools(tools_args) => tools::run(tools_args.command).await.map_err(Into::into),
    };

    if let Err(err) = res {
        if let Some(BeanError::SubprocessExit { code }) = err.downcast_ref::<BeanError>() {
            std::process::exit(*code);
        }
        return Err(err);
    }

    Ok(())
}
