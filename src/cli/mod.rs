use std::path::PathBuf;

use clap::Parser;

/// Privacy-first, non-destructive, pure-Rust terminal application for stripping metadata from image and video files.
#[derive(Debug, Clone, Parser)]
#[command(name = "meta-cleaner", version, about)]
pub struct CliArgs {
    /// Use ASCII-only box drawing and badges instead of Unicode symbols.
    #[arg(long)]
    pub ascii: bool,

    /// Optional starting directory path to focus on launch.
    #[arg(short, long, value_name = "DIR")]
    pub path: Option<PathBuf>,
}

/// Parses command-line arguments.
pub fn parse_args() -> CliArgs {
    CliArgs::parse()
}
