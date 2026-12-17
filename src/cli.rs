use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::model::{Language, SymbolKind};

#[derive(Debug, Parser)]
#[command(
    name = "symatlas",
    version,
    about = "Parallel repository symbol map, dependency graph generator, and stdio MCP server",
    long_about = None
)]
pub struct Cli {
    /// Include files ignored by .gitignore
    #[arg(long, global = true)]
    pub no_ignore: bool,

    /// Control ANSI color output on stdout
    #[arg(long, global = true, value_enum, default_value_t = ColorChoice::Auto)]
    pub color: ColorChoice,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Generate a ranked repository map, Mermaid graph, or JSON index
    Map(MapArgs),

    /// Search extracted symbols by name
    Search(SearchArgs),

    /// Inspect one file's symbols, imports, and reverse dependents
    Inspect(InspectArgs),

    /// Run a Model Context Protocol (JSON-RPC 2.0) server over stdio
    Mcp(McpArgs),
}

#[derive(Debug, Args)]
pub struct MapArgs {
    /// Repository root directory (defaults to the current directory)
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Output format
    #[arg(short = 'f', long, value_enum, default_value_t = MapFormat::Llm)]
    pub format: MapFormat,

    /// Approximate character budget for the `llm` map (0 disables truncation)
    #[arg(long, default_value_t = 0)]
    pub max_chars: usize,

    /// Maximum number of files to show in the map (0 shows all matched files)
    #[arg(short = 'n', long, default_value_t = 0)]
    pub max_files: usize,

    /// Restrict scan to specific languages (repeatable)
    #[arg(short = 'l', long, value_enum)]
    pub lang: Vec<Language>,

    /// Include non-exported / private symbols
    #[arg(long)]
    pub include_private: bool,

    /// Omit symbol listings from `llm` and `summary` output
    #[arg(long)]
    pub no_symbols: bool,

    /// Omit internal dependency edge sections
    #[arg(long)]
    pub no_deps: bool,

    /// Focus the map or Mermaid graph around a path prefix or substring
    #[arg(long)]
    pub focus: Option<String>,

    /// Maximum traversal depth (hops) when using --focus with --format mermaid
    #[arg(long, default_value_t = 2)]
    pub depth: usize,

    /// Exit with code 1 if internal circular dependencies are detected
    #[arg(long)]
    pub fail_on_cycles: bool,
}

#[derive(Debug, Args)]
pub struct SearchArgs {
    /// Case-insensitive substring to match against symbol names
    pub query: String,

    /// Repository root directory
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Filter by symbol kind (repeatable)
    #[arg(short = 'k', long, value_enum)]
    pub kind: Vec<SymbolKind>,

    /// Include non-exported / private symbols
    #[arg(long)]
    pub include_private: bool,

    /// Maximum number of matches to print (0 shows all)
    #[arg(short = 'n', long, default_value_t = 30)]
    pub limit: usize,

    /// Output format
    #[arg(short = 'f', long, value_enum, default_value_t = SimpleFormat::Text)]
    pub format: SimpleFormat,
}

#[derive(Debug, Args)]
pub struct InspectArgs {
    /// Repository-relative file path to inspect
    pub file: String,

    /// Repository root directory
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Include non-exported / private symbols
    #[arg(long)]
    pub include_private: bool,

    /// Output format
    #[arg(short = 'f', long, value_enum, default_value_t = SimpleFormat::Text)]
    pub format: SimpleFormat,
}

#[derive(Debug, Args)]
pub struct McpArgs {
    /// Repository root directory to expose over MCP
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Re-scan the repository on every tool call instead of reusing the in-memory index
    #[arg(long)]
    pub no_cache: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum MapFormat {
    Llm,
    Mermaid,
    Summary,
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SimpleFormat {
    Text,
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ColorChoice {
    Auto,
    Always,
    Never,
}
