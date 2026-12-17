use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Instant;

use anyhow::Result;
use ignore::WalkBuilder;

use crate::graph::{RepoMetadata, join_posix, parent_posix, resolve_and_rank};
use crate::model::{FileNode, Language, RepoIndex, RepoStats, SearchHit, SymbolKind, Visibility};
use crate::parser::parse_source;

const SKIP_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    ".next",
    ".nuxt",
    ".venv",
    "venv",
    "__pycache__",
    "vendor",
    ".idea",
    ".vscode",
    "coverage",
];

const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct IndexOptions {
    pub no_ignore: bool,
    pub languages: Vec<Language>,
}

struct Candidate {
    abs: PathBuf,
    rel: String,
    lang: Language,
    bytes: u64,
}

pub fn build_index(root: &Path, display_root: String, opts: &IndexOptions) -> Result<RepoIndex> {
    let started = Instant::now();
    let mut candidates = Vec::new();
    let mut meta = RepoMetadata::default();

    let mut walker = WalkBuilder::new(root);
    walker
        .hidden(false)
        .git_ignore(!opts.no_ignore)
        .git_exclude(!opts.no_ignore)
        .git_global(false)
        .require_git(false)
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            if entry.file_type().is_some_and(|ft| ft.is_dir()) {
                let name = entry.file_name().to_string_lossy();
                return !SKIP_DIRS.iter().any(|skip| *skip == name.as_ref());
            }
            true
        });

    for entry in walker.build().flatten() {
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let abs = entry.path();
        let Ok(rel_path) = abs.strip_prefix(root) else {
            continue;
        };
        let rel = to_posix(rel_path);
        let fname = entry.file_name().to_string_lossy();

        if fname == "Cargo.toml" {
            parse_cargo_manifest(abs, &rel, &mut meta);
            continue;
        }
        if fname == "go.mod" {
            parse_go_mod(abs, &rel, &mut meta);
            continue;
        }
        if fname == "package.json" {
            parse_package_json(abs, &rel, &mut meta);
            continue;
        }

        let Some(ext) = abs.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let Some(lang) = Language::from_extension(ext) else {
            continue;
        };
        if !opts.languages.is_empty() && !opts.languages.contains(&lang) {
            continue;
        }
        let Ok(fs_meta) = entry.metadata() else {
            continue;
        };
        if fs_meta.len() > MAX_FILE_BYTES {
            continue;
        }

        candidates.push(Candidate {
            abs: abs.to_path_buf(),
            rel,
            lang,
            bytes: fs_meta.len(),
        });
    }

    candidates.sort_by(|a, b| a.rel.cmp(&b.rel));
    meta.go_modules
        .sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));

    let mut files = parse_parallel(&candidates, &meta.declared_entries);
    files.sort_by(|a, b| a.path.cmp(&b.path));

    let (edges, cycles) = resolve_and_rank(&mut files, &meta);

    let mut languages: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_lines = 0usize;
    let mut public_symbols = 0usize;
    let mut total_symbols = 0usize;
    let mut entry_points = Vec::new();

    for f in &files {
        *languages.entry(f.language.to_string()).or_insert(0) += 1;
        total_lines += f.lines;
        total_symbols += f.symbols.len();
        public_symbols += f
            .symbols
            .iter()
            .filter(|s| s.visibility == Visibility::Public)
            .count();
        if f.is_entry_point {
            entry_points.push(f.path.clone());
        }
    }
    entry_points.sort();

    let stats = RepoStats {
        file_count: files.len(),
        total_lines,
        public_symbols,
        total_symbols,
        internal_edges: edges.len(),
        cycle_count: cycles.len(),
        languages,
    };

    Ok(RepoIndex {
        root: display_root,
        entry_points,
        files,
        edges,
        cycles,
        stats,
        elapsed_ms: started.elapsed().as_millis(),
    })
}

fn parse_parallel(candidates: &[Candidate], declared_entries: &BTreeSet<String>) -> Vec<FileNode> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let workers = thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1)
        .clamp(1, 16)
        .min(candidates.len());

    if workers == 1 || candidates.len() < 8 {
        return candidates
            .iter()
            .filter_map(|c| parse_one(c, declared_entries))
            .collect();
    }

    let chunk_size = candidates.len().div_ceil(workers);
    thread::scope(|scope| {
        let handles: Vec<_> = candidates
            .chunks(chunk_size)
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .filter_map(|c| parse_one(c, declared_entries))
                        .collect::<Vec<_>>()
                })
            })
            .collect();

        let mut out = Vec::with_capacity(candidates.len());
        for h in handles {
            if let Ok(part) = h.join() {
                out.extend(part);
            }
        }
        out
    })
}

fn parse_one(c: &Candidate, declared_entries: &BTreeSet<String>) -> Option<FileNode> {
    let src = fs::read_to_string(&c.abs).ok()?;
    let lines = if src.is_empty() {
        0
    } else {
        src.lines().count()
    };
    let parsed = parse_source(&src, c.lang);
    let is_entry_point = declared_entries.contains(&c.rel) || is_conventional_entry(&c.rel, c.lang);
    Some(FileNode {
        path: c.rel.clone(),
        language: c.lang,
        lines,
        bytes: c.bytes,
        is_entry_point,
        symbols: parsed.symbols,
        raw_imports: parsed.raw_imports,
        imports: Vec::new(),
        imported_by: Vec::new(),
        rank: 0.0,
    })
}

fn is_conventional_entry(rel: &str, lang: Language) -> bool {
    let lower = rel.to_ascii_lowercase();
    let base = lower.rsplit('/').next().unwrap_or(&lower);
    let depth = lower.matches('/').count();

    match lang {
        Language::Rust => {
            lower == "src/main.rs"
                || lower == "src/lib.rs"
                || lower.ends_with("/src/main.rs")
                || lower.ends_with("/src/lib.rs")
                || lower.contains("/src/bin/")
                || lower.starts_with("src/bin/")
        }
        Language::TypeScript | Language::JavaScript => {
            depth <= 1
                && matches!(
                    base,
                    "index.ts"
                        | "index.tsx"
                        | "index.js"
                        | "index.jsx"
                        | "main.ts"
                        | "main.tsx"
                        | "main.js"
                        | "app.ts"
                        | "app.tsx"
                        | "app.js"
                        | "server.ts"
                        | "server.js"
                        | "cli.ts"
                        | "cli.js"
                )
        }
        Language::Python => {
            base == "__main__.py"
                || (depth <= 1
                    && matches!(
                        base,
                        "main.py"
                            | "app.py"
                            | "server.py"
                            | "cli.py"
                            | "manage.py"
                            | "wsgi.py"
                            | "asgi.py"
                    ))
        }
        Language::Go => lower == "main.go" || (base == "main.go" && lower.starts_with("cmd/")),
    }
}

fn parse_cargo_manifest(abs: &Path, rel: &str, meta: &mut RepoMetadata) {
    let Ok(raw) = fs::read_to_string(abs) else {
        return;
    };
    let Ok(val) = toml::from_str::<toml::Value>(&raw) else {
        return;
    };
    let dir = parent_posix(rel);
    if let Some(pkg) = val.get("package").and_then(toml::Value::as_table)
        && let Some(name) = pkg.get("name").and_then(toml::Value::as_str)
    {
        let norm = name.replace('-', "_");
        let src_dir = join_posix(dir, "src");
        meta.rust_crates.insert(norm, src_dir);
    }
    if let Some(lib) = val.get("lib").and_then(toml::Value::as_table)
        && let Some(p) = lib.get("path").and_then(toml::Value::as_str)
    {
        meta.declared_entries
            .insert(join_posix(dir, p.trim_start_matches("./")));
    }
    if let Some(bins) = val.get("bin").and_then(toml::Value::as_array) {
        for bin in bins {
            if let Some(p) = bin.get("path").and_then(toml::Value::as_str) {
                meta.declared_entries
                    .insert(join_posix(dir, p.trim_start_matches("./")));
            }
        }
    }
}

fn parse_go_mod(abs: &Path, rel: &str, meta: &mut RepoMetadata) {
    let Ok(raw) = fs::read_to_string(abs) else {
        return;
    };
    let dir = parent_posix(rel).to_string();
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("module ") {
            let mod_path = rest
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches('"');
            if !mod_path.is_empty() {
                meta.go_modules.push((dir, mod_path.to_string()));
                break;
            }
        }
    }
}

fn parse_package_json(abs: &Path, rel: &str, meta: &mut RepoMetadata) {
    let Ok(raw) = fs::read_to_string(abs) else {
        return;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return;
    };
    let dir = parent_posix(rel);
    for key in ["main", "module"] {
        if let Some(p) = val.get(key).and_then(serde_json::Value::as_str) {
            let cleaned = p.trim_start_matches("./");
            if !cleaned.is_empty() {
                meta.declared_entries.insert(join_posix(dir, cleaned));
            }
        }
    }
    if let Some(bin) = val.get("bin") {
        if let Some(p) = bin.as_str() {
            meta.declared_entries
                .insert(join_posix(dir, p.trim_start_matches("./")));
        } else if let Some(map) = bin.as_object() {
            for v in map.values() {
                if let Some(p) = v.as_str() {
                    meta.declared_entries
                        .insert(join_posix(dir, p.trim_start_matches("./")));
                }
            }
        }
    }
}

pub fn search_symbols(
    index: &RepoIndex,
    query: &str,
    kinds: &[SymbolKind],
    include_private: bool,
    limit: usize,
) -> Vec<SearchHit> {
    let needle = query.trim().to_ascii_lowercase();
    let mut hits = Vec::new();
    for f in &index.files {
        for s in &f.symbols {
            if !include_private && s.visibility == Visibility::Private {
                continue;
            }
            if !kinds.is_empty() && !kinds.contains(&s.kind) {
                continue;
            }
            let full_name = match &s.parent {
                Some(p) => format!("{p}.{}", s.name),
                None => s.name.clone(),
            };
            if !needle.is_empty()
                && !s.name.to_ascii_lowercase().contains(&needle)
                && !full_name.to_ascii_lowercase().contains(&needle)
            {
                continue;
            }
            hits.push(SearchHit {
                path: f.path.clone(),
                language: f.language,
                name: s.name.clone(),
                kind: s.kind,
                visibility: s.visibility,
                line: s.line,
                signature: s.signature.clone(),
                parent: s.parent.clone(),
            });
        }
    }

    hits.sort_by(|a, b| {
        let a_exact = a.name.eq_ignore_ascii_case(&needle);
        let b_exact = b.name.eq_ignore_ascii_case(&needle);
        let a_prefix = a.name.to_ascii_lowercase().starts_with(&needle);
        let b_prefix = b.name.to_ascii_lowercase().starts_with(&needle);
        b_exact
            .cmp(&a_exact)
            .then_with(|| b_prefix.cmp(&a_prefix))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line.cmp(&b.line))
    });

    if limit > 0 && hits.len() > limit {
        hits.truncate(limit);
    }
    hits
}

pub fn find_file<'a>(index: &'a RepoIndex, requested: &str) -> Option<&'a FileNode> {
    let cleaned = requested.trim().replace('\\', "/");
    let stripped = cleaned.trim_start_matches("./");
    index
        .files
        .iter()
        .find(|f| f.path == stripped || f.path.eq_ignore_ascii_case(stripped))
}

pub fn to_posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}
