use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::Parser;
use serde_json::json;

use symatlas::cli::{Cli, Commands, MapFormat, SimpleFormat};
use symatlas::index::{IndexOptions, build_index, find_file, search_symbols, to_posix};
use symatlas::mcp::McpServer;
use symatlas::model::Visibility;
use symatlas::render::{
    MapRenderOptions, render_inspect, render_llm, render_mermaid, render_search, render_summary,
};

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            let _ = writeln!(io::stderr(), "symatlas: error: {err:#}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Map(args) => {
            let (root, display_root) = resolve_dir(&args.path)?;
            let index = build_index(
                &root,
                display_root,
                &IndexOptions {
                    no_ignore: cli.no_ignore,
                    languages: args.lang.clone(),
                },
            )?;
            let opts = MapRenderOptions {
                max_chars: args.max_chars,
                max_files: args.max_files,
                include_private: args.include_private,
                no_symbols: args.no_symbols,
                no_deps: args.no_deps,
                focus: args.focus,
                depth: args.depth,
            };

            let rendered = match args.format {
                MapFormat::Llm => render_llm(&index, &opts),
                MapFormat::Mermaid => render_mermaid(&index, &opts),
                MapFormat::Summary => render_summary(&index, &opts, cli.color),
                MapFormat::Json => format!("{}\n", serde_json::to_string_pretty(&index)?),
            };
            print!("{rendered}");

            if args.fail_on_cycles && !index.cycles.is_empty() {
                Ok(ExitCode::from(1))
            } else {
                Ok(ExitCode::SUCCESS)
            }
        }
        Commands::Search(args) => {
            let (root, display_root) = resolve_dir(&args.path)?;
            let index = build_index(
                &root,
                display_root,
                &IndexOptions {
                    no_ignore: cli.no_ignore,
                    languages: Vec::new(),
                },
            )?;
            let hits = search_symbols(
                &index,
                &args.query,
                &args.kind,
                args.include_private,
                args.limit,
            );
            match args.format {
                SimpleFormat::Json => println!("{}", serde_json::to_string_pretty(&hits)?),
                SimpleFormat::Text => print!("{}", render_search(&hits, &args.query, cli.color)),
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Inspect(args) => {
            let (root, display_root) = resolve_dir(&args.path)?;
            let index = build_index(
                &root,
                display_root,
                &IndexOptions {
                    no_ignore: cli.no_ignore,
                    languages: Vec::new(),
                },
            )?;
            let Some(file) = find_file(&index, &args.file) else {
                let _ = writeln!(
                    io::stderr(),
                    "symatlas: '{}' was not found in the index (missing, ignored, or unsupported language).",
                    args.file
                );
                return Ok(ExitCode::from(1));
            };
            match args.format {
                SimpleFormat::Json => {
                    let symbols: Vec<_> = file
                        .symbols
                        .iter()
                        .filter(|s| args.include_private || s.visibility == Visibility::Public)
                        .collect();
                    let body = json!({
                        "path": file.path,
                        "language": file.language,
                        "lines": file.lines,
                        "is_entry_point": file.is_entry_point,
                        "rank": file.rank,
                        "symbols": symbols,
                        "imports": file.imports,
                        "imported_by": file.imported_by,
                    });
                    println!("{}", serde_json::to_string_pretty(&body)?);
                }
                SimpleFormat::Text => {
                    print!("{}", render_inspect(file, args.include_private, cli.color));
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Commands::Mcp(args) => {
            let (root, display_root) = resolve_dir(&args.path)?;
            let mut server = McpServer::new(root, display_root, cli.no_ignore, args.no_cache);
            server.serve_stdio()?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn resolve_dir(path: &Path) -> Result<(PathBuf, String)> {
    if !path.exists() {
        bail!("path does not exist: {}", path.display());
    }
    if !path.is_dir() {
        bail!("path is not a directory: {}", path.display());
    }
    let canonical =
        fs::canonicalize(path).with_context(|| format!("failed to resolve {}", path.display()))?;
    let raw = to_posix(path);
    let display = raw.strip_prefix("//?/").unwrap_or(&raw).to_string();
    Ok((canonical, display))
}
