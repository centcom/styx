use std::path::PathBuf;

use clap::{Parser, Subcommand};
use styx::{config::Config, state::App};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[arg(
        short,
        long,
        env = "STYX_CONFIG",
        default_value = "styx.toml",
        global = true
    )]
    config: PathBuf,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// run the cdn (default)
    Serve,
    /// import content.db / manifest.db from a C# Robust.Cdn install
    Import {
        #[arg(long)]
        content_db: Option<PathBuf>,
        #[arg(long)]
        manifest_db: Option<PathBuf>,
    },
    /// convert Robust.Cdn appsettings.json into styx.toml
    ConvertConfig {
        input: PathBuf,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// ingest new versions for a fork right now
    Ingest { fork: Option<String> },
    /// delete unreferenced content and blobs (stop the server first)
    Gc {
        #[arg(long)]
        dry_run: bool,
    },
    /// rehash every blob and report corrupted ones
    Verify,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    if let Some(Cmd::ConvertConfig { input, output }) = &cli.cmd {
        let toml = styx::convert::convert_file(input)?;
        match output {
            Some(p) => std::fs::write(p, toml)?,
            None => print!("{toml}"),
        }
        return Ok(());
    }

    let cfg = Config::load(&cli.config)?;
    match cli.cmd.unwrap_or(Cmd::Serve) {
        Cmd::Serve => styx::server::serve(cfg).await,
        cmd => {
            styx::logging::setup_cli();
            let app = App::new(cfg).await?;
            match cmd {
                Cmd::Import {
                    content_db,
                    manifest_db,
                } => styx::import::run(&app, content_db.as_deref(), manifest_db.as_deref()).await,
                Cmd::Ingest { fork } => {
                    let forks: Vec<String> = match fork {
                        Some(f) => vec![f],
                        None => app.cfg.forks.keys().cloned().collect(),
                    };
                    for f in forks {
                        let n = styx::jobs::ingest_fork(&app, &f).await?;
                        println!("{f}: {n} new versions");
                    }
                    Ok(())
                }
                Cmd::Gc { dry_run } => {
                    let r = styx::jobs::gc(&app, dry_run, false).await?;
                    println!(
                        "{}versions: {}, blobs: {} ({:.1} MiB), stray files: {}",
                        if dry_run { "[dry run] " } else { "" },
                        r.versions,
                        r.blobs,
                        r.bytes as f64 / 1048576.0,
                        r.stray_files
                    );
                    Ok(())
                }
                Cmd::Verify => {
                    let bad = styx::verify::run(&app).await?;
                    if bad > 0 {
                        anyhow::bail!("{bad} corrupted blobs");
                    }
                    Ok(())
                }
                Cmd::Serve | Cmd::ConvertConfig { .. } => unreachable!(),
            }
        }
    }
}
