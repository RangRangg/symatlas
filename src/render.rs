use std::collections::{BTreeMap, BTreeSet};
use std::io::IsTerminal;

use crate::cli::ColorChoice;
use crate::graph::focus_neighborhood;
use crate::model::{FileNode, RepoIndex, SearchHit, Visibility};

#[derive(Debug, Clone)]
pub struct MapRenderOptions {
    pub max_chars: usize,
    pub max_files: usize,
    pub include_private: bool,
    pub no_symbols: bool,
    pub no_deps: bool,
    pub focus: Option<String>,
    pub depth: usize,
}

#[derive(Clone, Copy)]
struct Palette {
    enabled: bool,
}

impl Palette {
    fn resolve(choice: ColorChoice) -> Self {
        let enabled = match choice {
            ColorChoice::Always => true,
            ColorChoice::Never => false,
            ColorChoice::Auto => {
                if std::env::var_os("NO_COLOR").is_some() {
                    false
                } else if std::env::var("CLICOLOR_FORCE").is_ok_and(|v| v != "0" && !v.is_empty()) {
                    true
                } else {
                    std::io::stdout().is_terminal()
                }
            }
        };
        Self { enabled }
    }

    fn paint(&self, code: &str, text: &str) -> String {
        if self.enabled {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    fn bold(&self, text: &str) -> String {
        self.paint("1", text)
    }

    fn dim(&self, text: &str) -> String {
        self.paint("2", text)
    }

    fn accent(&self, text: &str) -> String {
        self.paint("36", text)
    }

    fn yellow(&self, text: &str) -> String {
        self.paint("33", text)
    }
}

pub fn render_llm(index: &RepoIndex, opts: &MapRenderOptions) -> String {
    let mut out = String::new();
    let s = &index.stats;

    let lang_summary: Vec<String> = s
        .languages
        .iter()
        .map(|(k, v)| format!("{k}({v})"))
        .collect();

    out.push_str(&format!("# Repo map: {}\n", index.root));
    out.push_str(&format!(
        "files: {} | lines: {} | public symbols: {} | internal edges: {} | cycles: {}",
        format_num(s.file_count),
        format_num(s.total_lines),
        format_num(s.public_symbols),
        format_num(s.internal_edges),
        s.cycle_count
    ));
    if !lang_summary.is_empty() {
        out.push_str(&format!(" | languages: {}", lang_summary.join(", ")));
    }
    out.push('\n');

    if index.files.is_empty() {
        out.push_str("\nNo supported source files found (Rust, TypeScript, JavaScript, Python, Go).\nPass --no-ignore or remove --lang filters if files are excluded.\n");
        return out;
    }

    if !index.entry_points.is_empty() {
        out.push_str(&format!(
            "entry points: {}\n",
            index.entry_points.join(", ")
        ));
    }

    if !index.cycles.is_empty() && !opts.no_deps {
        out.push_str("\ncycles:\n");
        for cycle in &index.cycles {
            out.push_str(&format!("- {}\n", cycle.join(" <-> ")));
        }
    }

    let selected = select_ranked_files(index, opts.focus.as_deref(), opts.depth);
    if selected.is_empty() {
        if let Some(f) = &opts.focus {
            out.push_str(&format!(
                "\nNo files matched focus '{f}'. Pass a repository-relative path or substring, or omit --focus.\n"
            ));
        }
        return out;
    }

    let cap = if opts.max_files == 0 {
        selected.len()
    } else {
        selected.len().min(opts.max_files)
    };

    out.push_str("\nfiles (ranked by dependency centrality):\n");
    let mut shown = 0usize;
    let mut truncated_by_chars = false;
    let reserve_footer = 110usize;

    for &idx in &selected[..cap] {
        let block = format_file_block(
            &index.files[idx],
            opts.include_private,
            opts.no_symbols,
            opts.no_deps,
        );
        if opts.max_chars > 0
            && shown > 0
            && out.len() + block.len() + reserve_footer > opts.max_chars
        {
            truncated_by_chars = true;
            break;
        }
        out.push_str(&block);
        shown += 1;
    }

    let omitted = selected.len().saturating_sub(shown);
    if omitted > 0 {
        if truncated_by_chars {
            out.push_str(&format!(
                "\n... omitted {omitted} lower-ranked file(s) to fit max_chars={}. Pass --max-chars 0 or --focus <path> to expand.\n",
                opts.max_chars
            ));
        } else {
            out.push_str(&format!(
                "\n... omitted {omitted} lower-ranked file(s) (pass --max-files 0 to show all).\n"
            ));
        }
    }

    out
}

fn format_file_block(
    f: &FileNode,
    include_private: bool,
    no_symbols: bool,
    no_deps: bool,
) -> String {
    let mut block = String::new();
    let entry_tag = if f.is_entry_point { ", entry" } else { "" };
    block.push_str(&format!(
        "\n{} [{}{}, {}L, in:{}, out:{}]\n",
        f.path,
        f.language,
        entry_tag,
        f.lines,
        f.imported_by.len(),
        f.imports.len()
    ));

    if !no_symbols {
        for sym in &f.symbols {
            if !include_private && sym.visibility == Visibility::Private {
                continue;
            }
            let prefix = match &sym.parent {
                Some(p) => format!("{p}."),
                None => String::new(),
            };
            let vis = if sym.visibility == Visibility::Private {
                "priv "
            } else {
                ""
            };
            block.push_str(&format!(
                "  L{:<4} {}{} {}{}  | {}\n",
                sym.line, vis, sym.kind, prefix, sym.name, sym.signature
            ));
        }
    }

    if !no_deps && !f.imports.is_empty() {
        block.push_str(&format!("  -> {}\n", f.imports.join(", ")));
    }

    block
}

pub fn render_mermaid(index: &RepoIndex, opts: &MapRenderOptions) -> String {
    let mut out = String::from("flowchart LR\n");
    if index.files.is_empty() {
        out.push_str("  %% No supported source files found.\n");
        return out;
    }

    let mut chosen = select_ranked_files(index, opts.focus.as_deref(), opts.depth);
    if opts.max_files > 0 && chosen.len() > opts.max_files {
        chosen.truncate(opts.max_files);
    }
    let chosen_paths: BTreeSet<&str> = chosen
        .iter()
        .map(|&i| index.files[i].path.as_str())
        .collect();

    let relevant_edges: Vec<(&str, &str)> = index
        .edges
        .iter()
        .filter(|e| chosen_paths.contains(e.from.as_str()) && chosen_paths.contains(e.to.as_str()))
        .map(|e| (e.from.as_str(), e.to.as_str()))
        .collect();

    if relevant_edges.is_empty() {
        if let Some(f) = &opts.focus {
            out.push_str(&format!(
                "  %% No internal dependency edges matched focus '{f}'.\n"
            ));
        } else {
            out.push_str("  %% No internal dependency edges found.\n");
        }
        return out;
    }

    let mut used_paths: BTreeSet<&str> = BTreeSet::new();
    for (from, to) in &relevant_edges {
        used_paths.insert(from);
        used_paths.insert(to);
    }

    let entry_set: BTreeSet<&str> = index.entry_points.iter().map(String::as_str).collect();
    let mut ids: BTreeMap<&str, String> = BTreeMap::new();
    for (i, path) in used_paths.iter().enumerate() {
        let id = format!("n{i}");
        let label = path.replace('"', "'");
        if entry_set.contains(path) {
            out.push_str(&format!("  {id}([\"{label}\"])\n"));
        } else {
            out.push_str(&format!("  {id}[\"{label}\"]\n"));
        }
        ids.insert(path, id);
    }

    for (from, to) in &relevant_edges {
        if let (Some(a), Some(b)) = (ids.get(from), ids.get(to)) {
            out.push_str(&format!("  {a} --> {b}\n"));
        }
    }

    out
}

pub fn render_summary(index: &RepoIndex, opts: &MapRenderOptions, color: ColorChoice) -> String {
    let palette = Palette::resolve(color);
    let mut out = String::new();
    let s = &index.stats;

    out.push_str(&format!(
        "{} {}  {}\n",
        palette.bold("symatlas"),
        palette.dim(env!("CARGO_PKG_VERSION")),
        palette.dim(&format!(
            "{}  ({} files, {} lines, {} edges, {} ms)",
            index.root,
            format_num(s.file_count),
            format_num(s.total_lines),
            format_num(s.internal_edges),
            index.elapsed_ms
        ))
    ));
    out.push_str(&format!("{}\n", palette.dim(&"-".repeat(76))));

    if index.files.is_empty() {
        out.push_str("No supported source files found (Rust, TypeScript, JavaScript, Python, Go).\nPass --no-ignore or remove --lang filters if files are excluded.\n");
        return out;
    }

    let selected = select_ranked_files(index, opts.focus.as_deref(), opts.depth);
    let cap = if opts.max_files == 0 {
        selected.len()
    } else {
        selected.len().min(opts.max_files)
    };

    if selected.is_empty() {
        out.push_str("No files matched the active --focus filter.\n");
        return out;
    }

    out.push_str(&format!(
        "{}\n",
        palette.dim(&format!(
            "{:>5}  {:>3}  {:>3}  {:>4}  {:>5}  {:<10}  {}",
            "RANK", "IN", "OUT", "SYMS", "LINES", "LANG", "PATH"
        ))
    ));

    for &idx in &selected[..cap] {
        let f = &index.files[idx];
        let sym_count = if opts.include_private {
            f.symbols.len()
        } else {
            f.symbols
                .iter()
                .filter(|sym| sym.visibility == Visibility::Public)
                .count()
        };
        let path_cell = if f.is_entry_point {
            palette.accent(&format!("{} (entry)", f.path))
        } else {
            f.path.clone()
        };
        out.push_str(&format!(
            "{:>5.2}  {:>3}  {:>3}  {:>4}  {:>5}  {:<10}  {}\n",
            f.rank,
            f.imported_by.len(),
            f.imports.len(),
            sym_count,
            f.lines,
            f.language,
            path_cell
        ));
    }

    if selected.len() > cap {
        out.push_str(&format!(
            "{}\n",
            palette.dim(&format!(
                "... and {} more file(s) (pass --max-files 0 to show all)",
                selected.len() - cap
            ))
        ));
    }

    if !index.cycles.is_empty() {
        out.push('\n');
        out.push_str(&format!(
            "{}\n",
            palette.yellow(&format!(
                "Detected {} dependency cycle(s):",
                index.cycles.len()
            ))
        ));
        for cycle in &index.cycles {
            out.push_str(&format!("  {}\n", cycle.join(" <-> ")));
        }
    }

    out
}

pub fn render_search(hits: &[SearchHit], query: &str, color: ColorChoice) -> String {
    let palette = Palette::resolve(color);
    if hits.is_empty() {
        return format!(
            "No symbols matched '{query}'. Pass --include-private to search non-exported symbols.\n"
        );
    }
    let mut out = String::new();
    for hit in hits {
        let loc = format!("{}:{}", hit.path, hit.line);
        let vis = if hit.visibility == Visibility::Private {
            palette.dim("priv ")
        } else {
            String::new()
        };
        out.push_str(&format!(
            "{}  {}{:<9}  {}\n",
            palette.accent(&format!("{loc:<36}")),
            vis,
            hit.kind,
            hit.signature
        ));
    }
    out
}

pub fn render_inspect(file: &FileNode, include_private: bool, color: ColorChoice) -> String {
    let palette = Palette::resolve(color);
    let mut out = String::new();
    let entry_tag = if file.is_entry_point { ", entry" } else { "" };
    out.push_str(&format!(
        "{}  {}\n",
        palette.bold(&file.path),
        palette.dim(&format!(
            "[{}{}, {} lines, rank {:.2}]",
            file.language, entry_tag, file.lines, file.rank
        ))
    ));

    out.push_str(&format!("\n{}\n", palette.bold("Symbols")));
    let mut sym_shown = 0usize;
    for sym in &file.symbols {
        if !include_private && sym.visibility == Visibility::Private {
            continue;
        }
        let vis = if sym.visibility == Visibility::Private {
            "priv "
        } else {
            ""
        };
        out.push_str(&format!(
            "  {}  {}{:<9}  {}\n",
            palette.dim(&format!("L{:<4}", sym.line)),
            vis,
            sym.kind,
            sym.signature
        ));
        sym_shown += 1;
    }
    if sym_shown == 0 {
        out.push_str(&format!("  {}\n", palette.dim("none")));
    }

    out.push_str(&format!("\n{}\n", palette.bold("Imports")));
    if file.imports.is_empty() {
        out.push_str(&format!("  {}\n", palette.dim("none")));
    } else {
        for imp in &file.imports {
            out.push_str(&format!("  -> {imp}\n"));
        }
    }

    out.push_str(&format!("\n{}\n", palette.bold("Imported by")));
    if file.imported_by.is_empty() {
        out.push_str(&format!("  {}\n", palette.dim("none")));
    } else {
        for dep in &file.imported_by {
            out.push_str(&format!("  <- {dep}\n"));
        }
    }

    out
}

fn select_ranked_files(index: &RepoIndex, focus: Option<&str>, depth: usize) -> Vec<usize> {
    let mut indices: Vec<usize> = match focus {
        Some(f) if !f.trim().is_empty() => focus_neighborhood(&index.files, f, depth)
            .into_iter()
            .collect(),
        _ => (0..index.files.len()).collect(),
    };
    indices.sort_by(|&a, &b| {
        let fa = &index.files[a];
        let fb = &index.files[b];
        fb.rank
            .total_cmp(&fa.rank)
            .then_with(|| fb.imported_by.len().cmp(&fa.imported_by.len()))
            .then_with(|| fa.path.cmp(&fb.path))
    });
    indices
}

fn format_num(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}
