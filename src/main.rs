mod cli;
mod config;
mod deps;
mod error;
mod fs_util;
mod jdk;
mod platform;
mod project;
mod tools;

use anyhow::Result;
use clap::Parser;

use crate::cli::{Cli, Commands};

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::New(new_args) => {
            project::run_new(new_args)?;
        }
        Commands::Init(init_args) => {
            project::run_init(init_args)?;
        }
        Commands::Add(add_args) => {
            deps::run_add(add_args).await?;
        }
        Commands::Remove(remove_args) => {
            deps::run_remove(remove_args).await?;
        }
        Commands::Sync(sync_args) => {
            deps::run_sync(sync_args).await?;
        }
        Commands::Update => {
            deps::run_update().await?;
        }
        Commands::Jdk(jdk_args) => {
            jdk::run(jdk_args.command).await?;
        }
        Commands::Tools(tools_args) => {
            tools::run(tools_args.command).await?;
        }
    }

    Ok(())
}
