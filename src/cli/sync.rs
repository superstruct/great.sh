use anyhow::{Context, Result};
use clap::{Args as ClapArgs, Subcommand};

use crate::cli::output;
use crate::config;
use crate::config::file::{backup, write_atomic};
use crate::sync;

#[derive(ClapArgs)]
pub struct Args {
    #[command(subcommand)]
    pub command: SyncCommand,
}

#[derive(Subcommand)]
pub enum SyncCommand {
    /// Save a snapshot of great.toml on this machine
    Push,
    /// Show or restore the latest snapshot
    Pull {
        /// Restore the snapshot to great.toml (backs up existing)
        #[arg(long)]
        apply: bool,
    },
}

pub fn run(args: Args) -> Result<()> {
    match args.command {
        SyncCommand::Push => run_push(),
        SyncCommand::Pull { apply } => run_pull(apply),
    }
}

fn run_push() -> Result<()> {
    output::header("great sync push");
    println!();

    // Find and read current config
    let config_path = match config::discover_config() {
        Ok(p) => p,
        Err(_) => {
            output::error("No great.toml found. Nothing to sync.");
            return Ok(());
        }
    };

    output::info(&format!("Config: {}", config_path.display()));

    // Export config
    let data = sync::export_config(&config_path)?;
    output::info(&format!("Config size: {} bytes", data.len()));

    let save_path = sync::save_local(&data)?;
    output::success(&format!("Saved to {}", save_path.display()));
    output::info("Snapshots stay on this machine; nothing is uploaded.");
    Ok(())
}

fn run_pull(apply: bool) -> Result<()> {
    output::header("great sync pull");
    println!();

    match sync::load_local()? {
        Some(data) => {
            output::info(&format!("Found sync blob: {} bytes", data.len()));

            // Verify the blob is valid TOML before applying
            let content =
                String::from_utf8(data.clone()).context("sync blob is not valid UTF-8")?;

            if let Err(e) = toml::from_str::<crate::config::schema::GreatConfig>(&content) {
                output::error(&format!("Sync blob contains invalid config: {}", e));
                output::info(
                    "The stored config may be corrupted. Run `great sync push` to re-sync.",
                );
                return Ok(());
            }

            if apply {
                // Find or default the config path
                let config_path = config::discover_config()
                    .unwrap_or_else(|_| std::path::PathBuf::from("great.toml"));

                // Backup existing config if it exists
                if config_path.exists() {
                    let saved = backup(&config_path)?;
                    output::info(&format!("Backed up existing config to {}", saved.display()));
                }

                // Write the pulled data
                write_atomic(&config_path, content.as_bytes())?;

                output::success(&format!("Applied sync data to {}", config_path.display()));
                output::info("Run `great apply` to provision the restored environment.");
            } else {
                // Preview mode: show the config content
                output::info("Sync blob content:");
                println!();
                // Show first 40 lines as preview
                for (i, line) in content.lines().enumerate() {
                    if i >= 40 {
                        output::info(&format!(
                            "  ... ({} more lines)",
                            content.lines().count() - 40
                        ));
                        break;
                    }
                    println!("  {}", line);
                }
                println!();
                output::info("Use `great sync pull --apply` to overwrite current config.");
            }
        }
        None => {
            output::warning("No sync data found. Run `great sync push` first.");
        }
    }

    Ok(())
}
