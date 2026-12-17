use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::model::{DependencyEdge, FileNode, Language};

const PAGERANK_DAMPING: f64 = 0.85;
const PAGERANK_ITERS: usize = 20;

#[derive(Debug, Default)]
pub struct RepoMetadata {
    /// Maps normalized Rust crate name (underscores) to its `src` root directory (POSIX, relative).
    pub rust_crates: BTreeMap<String, String>,
    /// Maps Go module directory (POSIX, relative; "" for repo root) to its module import path.
    pub go_modules: Vec<(String, String)>,
    /// Explicit entry points declared in Cargo.toml or package.json.
    pub declared_entries: BTreeSet<String>,
}

pub fn resolve_and_rank(
    files: &mut [FileNode],
    meta: &RepoMetadata,
) -> (Vec<DependencyEdge>, Vec<Vec<String>>) {
    let path_to_idx: BTreeMap<String, usize> = files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.path.clone(), i))
        .collect();

    let mut dir_to_go_files: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, f) in files.iter().enumerate() {
        if f.language == Language::Go && !f.path.ends_with("_test.go") {
            let dir = parent_posix(&f.path).to_string();
            dir_to_go_files.entry(dir).or_default().push(i);
        }
    }

    let n = files.len();
    let mut adj: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
    let mut rev: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];

    for (src_idx, file) in files.iter().enumerate() {
        for raw in &file.raw_imports {
            let targets = match file.language {
                Language::Rust => resolve_rust(
                    &file.path,
                    &raw.specifier,
                    raw.is_mod_decl,
                    &path_to_idx,
                    meta,
                ),
                Language::TypeScript | Language::JavaScript => {
                    resolve_ts_js(&file.path, &raw.specifier, &path_to_idx)
                }
                Language::Python => resolve_python(&file.path, &raw.specifier, &path_to_idx),
                Language::Go => resolve_go(&raw.specifier, &dir_to_go_files, meta),
            };
            for dst_idx in targets {
                if dst_idx != src_idx {
                    adj[src_idx].insert(dst_idx);
                    rev[dst_idx].insert(src_idx);
                }
            }
        }
    }

    let mut edges = Vec::new();
    let paths: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
    for (src_idx, file) in files.iter_mut().enumerate() {
        file.imports = adj[src_idx].iter().map(|&d| paths[d].clone()).collect();
        file.imported_by = rev[src_idx].iter().map(|&s| paths[s].clone()).collect();
        for &dst_idx in &adj[src_idx] {
            edges.push(DependencyEdge {
                from: paths[src_idx].clone(),
                to: paths[dst_idx].clone(),
            });
        }
    }
    edges.sort();

    let ranks = compute_pagerank(&adj, files);
    for (file, r) in files.iter_mut().zip(ranks) {
        file.rank = (r * 1000.0).round() / 1000.0;
    }

    let cycles = find_cycles(&adj, &paths);
    (edges, cycles)
}

fn compute_pagerank(adj: &[BTreeSet<usize>], files: &[FileNode]) -> Vec<f64> {
    let n = files.len();
    if n == 0 {
        return Vec::new();
    }
    let nf = n as f64;
    let mut rank = vec![1.0 / nf; n];
    let mut next = vec![0.0; n];

    for _ in 0..PAGERANK_ITERS {
        next.fill((1.0 - PAGERANK_DAMPING) / nf);
        let mut dangling = 0.0;
        for (i, neighbors) in adj.iter().enumerate() {
            if neighbors.is_empty() {
                dangling += rank[i];
            } else {
                let share = PAGERANK_DAMPING * rank[i] / neighbors.len() as f64;
                for &dst in neighbors {
                    next[dst] += share;
                }
            }
        }
        let dangling_share = PAGERANK_DAMPING * dangling / nf;
        for v in &mut next {
            *v += dangling_share;
        }
        std::mem::swap(&mut rank, &mut next);
    }

    // Slight boost for entry points so root wiring stays visible in truncated LLM maps.
    let max_r = rank.iter().copied().fold(0.0_f64, f64::max).max(1e-9);
    for (i, f) in files.iter().enumerate() {
        let mut score = rank[i] / max_r;
        if f.is_entry_point {
            score = (score + 0.15).min(1.0);
        }
        rank[i] = score;
    }
    rank
}

/// Finds strongly connected components of size >= 2 using Tarjan's algorithm.
fn find_cycles(adj: &[BTreeSet<usize>], paths: &[String]) -> Vec<Vec<String>> {
    struct State<'a> {
        adj: &'a [BTreeSet<usize>],
        index: usize,
        indices: Vec<Option<usize>>,
        lowlink: Vec<usize>,
        on_stack: Vec<bool>,
        stack: Vec<usize>,
        sccs: Vec<Vec<usize>>,
    }

    fn strongconnect(v: usize, st: &mut State<'_>) {
        st.indices[v] = Some(st.index);
        st.lowlink[v] = st.index;
        st.index += 1;
        st.stack.push(v);
        st.on_stack[v] = true;

        for &w in &st.adj[v] {
            if st.indices[w].is_none() {
                strongconnect(w, st);
                st.lowlink[v] = st.lowlink[v].min(st.lowlink[w]);
            } else if st.on_stack[w] {
                st.lowlink[v] = st.lowlink[v].min(st.indices[w].unwrap_or(st.lowlink[v]));
            }
        }

        if Some(st.lowlink[v]) == st.indices[v] {
            let mut comp = Vec::new();
            while let Some(w) = st.stack.pop() {
                st.on_stack[w] = false;
                comp.push(w);
                if w == v {
                    break;
                }
            }
            if comp.len() >= 2 {
                comp.sort_unstable();
                st.sccs.push(comp);
            }
        }
    }

    let n = adj.len();
    let mut st = State {
        adj,
        index: 0,
        indices: vec![None; n],
        lowlink: vec![0; n],
        on_stack: vec![false; n],
        stack: Vec::new(),
        sccs: Vec::new(),
    };

    for v in 0..n {
        if st.indices[v].is_none() {
            strongconnect(v, &mut st);
        }
    }

    let mut cycles: Vec<Vec<String>> = st
        .sccs
        .into_iter()
        .map(|comp| {
            let mut names: Vec<String> = comp.into_iter().map(|i| paths[i].clone()).collect();
            names.sort();
            names
        })
        .collect();
    cycles.sort();
    cycles
}

/// Returns the set of file indices reachable within `depth` hops of files matching `focus`.
pub fn focus_neighborhood(files: &[FileNode], focus: &str, depth: usize) -> BTreeSet<usize> {
    let needle = focus.to_ascii_lowercase().replace('\\', "/");
    let path_to_idx: BTreeMap<&str, usize> = files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.path.as_str(), i))
        .collect();

    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();

    for (i, f) in files.iter().enumerate() {
        if f.path.to_ascii_lowercase().contains(&needle) {
            visited.insert(i);
            queue.push_back((i, 0usize));
        }
    }

    while let Some((curr, dist)) = queue.pop_front() {
        if dist >= depth {
            continue;
        }
        for neighbor in files[curr].imports.iter().chain(&files[curr].imported_by) {
            if let Some(&ni) = path_to_idx.get(neighbor.as_str())
                && visited.insert(ni)
            {
                queue.push_back((ni, dist + 1));
            }
        }
    }

    visited
}

fn resolve_rust(
    from_path: &str,
    spec: &str,
    is_mod_decl: bool,
    index: &BTreeMap<String, usize>,
    meta: &RepoMetadata,
) -> Vec<usize> {
    let from_dir = parent_posix(from_path);
    let from_stem = file_stem(from_path);

    if is_mod_decl {
        let candidates = if from_stem == "lib" || from_stem == "main" || from_stem == "mod" {
            vec![
                join_posix(from_dir, &format!("{spec}.rs")),
                join_posix(from_dir, &format!("{spec}/mod.rs")),
            ]
        } else {
            vec![
                join_posix(from_dir, &format!("{from_stem}/{spec}.rs")),
                join_posix(from_dir, &format!("{from_stem}/{spec}/mod.rs")),
            ]
        };
        return first_match(&candidates, index);
    }

    let parts: Vec<&str> = spec.split("::").filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return Vec::new();
    }

    let (base_dir, rest): (String, &[&str]) = if parts[0] == "crate" {
        (find_rust_crate_root(from_path, meta), &parts[1..])
    } else if parts[0] == "self" {
        (rust_module_dir(from_path), &parts[1..])
    } else if parts[0] == "super" {
        let mut dir = rust_module_dir(from_path);
        let mut consumed = 0usize;
        while consumed < parts.len() && parts[consumed] == "super" {
            dir = parent_posix(&dir).to_string();
            consumed += 1;
        }
        (dir, &parts[consumed..])
    } else if let Some(crate_src) = meta.rust_crates.get(parts[0]) {
        (crate_src.clone(), &parts[1..])
    } else {
        return Vec::new();
    };

    if rest.is_empty() {
        return first_match(&[join_posix(&base_dir, "lib.rs")], index);
    }

    // Walk from the longest prefix down so `crate::model::Symbol` resolves to `src/model.rs`.
    for len in (1..=rest.len()).rev() {
        let rel = rest[..len].join("/");
        let candidates = [
            join_posix(&base_dir, &format!("{rel}.rs")),
            join_posix(&base_dir, &format!("{rel}/mod.rs")),
        ];
        let hit = first_match(&candidates, index);
        if !hit.is_empty() {
            return hit;
        }
    }
    first_match(&[join_posix(&base_dir, "lib.rs")], index)
}

fn find_rust_crate_root(from_path: &str, meta: &RepoMetadata) -> String {
    let mut best: Option<&str> = None;
    for src_dir in meta.rust_crates.values() {
        let prefix = if src_dir.is_empty() {
            String::new()
        } else {
            format!("{src_dir}/")
        };
        if from_path.starts_with(&prefix) && best.is_none_or(|b| src_dir.len() > b.len()) {
            best = Some(src_dir.as_str());
        }
    }
    if let Some(found) = best {
        return found.to_string();
    }
    if from_path.starts_with("src/") {
        "src".to_string()
    } else if let Some(idx) = from_path.find("/src/") {
        from_path[..idx + 4].to_string()
    } else {
        parent_posix(from_path).to_string()
    }
}

fn rust_module_dir(from_path: &str) -> String {
    let dir = parent_posix(from_path);
    let stem = file_stem(from_path);
    if stem == "lib" || stem == "main" || stem == "mod" {
        dir.to_string()
    } else {
        join_posix(dir, stem)
    }
}

fn resolve_ts_js(from_path: &str, spec: &str, index: &BTreeMap<String, usize>) -> Vec<usize> {
    if !spec.starts_with('.') {
        return Vec::new();
    }
    let from_dir = parent_posix(from_path);
    let base = normalize_rel(&join_posix(from_dir, spec));
    let mut candidates = vec![base.clone()];
    // TypeScript ESM imports often write `.js` to refer to sibling `.ts` sources.
    let stripped = base
        .strip_suffix(".js")
        .or_else(|| base.strip_suffix(".jsx"))
        .or_else(|| base.strip_suffix(".mjs"))
        .or_else(|| base.strip_suffix(".cjs"))
        .unwrap_or(&base);
    for ext in ["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"] {
        candidates.push(format!("{stripped}.{ext}"));
    }
    for ext in ["ts", "tsx", "js", "jsx", "mjs"] {
        candidates.push(format!("{stripped}/index.{ext}"));
    }
    first_match(&candidates, index)
}

fn resolve_python(from_path: &str, spec: &str, index: &BTreeMap<String, usize>) -> Vec<usize> {
    let dots = spec.chars().take_while(|&c| c == '.').count();
    let rest = &spec[dots..];
    let rel_mod = rest.replace('.', "/");

    let base_dir = if dots > 0 {
        let mut dir = parent_posix(from_path).to_string();
        for _ in 1..dots {
            dir = parent_posix(&dir).to_string();
        }
        dir
    } else {
        String::new()
    };

    let joined = if rel_mod.is_empty() {
        base_dir
    } else {
        join_posix(&base_dir, &rel_mod)
    };
    let mut candidates = vec![format!("{joined}.py"), format!("{joined}/__init__.py")];
    if dots == 0 {
        candidates.push(format!("src/{joined}.py"));
        candidates.push(format!("src/{joined}/__init__.py"));
    }
    first_match(&candidates, index)
}

fn resolve_go(
    spec: &str,
    dir_to_go_files: &BTreeMap<String, Vec<usize>>,
    meta: &RepoMetadata,
) -> Vec<usize> {
    for (mod_dir, mod_path) in &meta.go_modules {
        if let Some(rest) = spec.strip_prefix(mod_path.as_str())
            && (rest.is_empty() || rest.starts_with('/'))
        {
            let sub = rest.trim_start_matches('/');
            let pkg_dir = if sub.is_empty() {
                mod_dir.clone()
            } else {
                join_posix(mod_dir, sub)
            };
            if let Some(files) = dir_to_go_files.get(&pkg_dir) {
                return files.clone();
            }
        }
    }
    Vec::new()
}

fn first_match(candidates: &[String], index: &BTreeMap<String, usize>) -> Vec<usize> {
    for c in candidates {
        if let Some(&idx) = index.get(c.as_str()) {
            return vec![idx];
        }
    }
    Vec::new()
}

pub fn parent_posix(path: &str) -> &str {
    path.rsplit_once('/').map(|(p, _)| p).unwrap_or("")
}

pub fn file_stem(path: &str) -> &str {
    let base = path.rsplit('/').next().unwrap_or(path);
    base.rsplit_once('.').map(|(s, _)| s).unwrap_or(base)
}

pub fn join_posix(dir: &str, child: &str) -> String {
    if dir.is_empty() {
        child.to_string()
    } else if child.is_empty() {
        dir.to_string()
    } else {
        format!("{dir}/{child}")
    }
}

fn normalize_rel(path: &str) -> String {
    let mut stack: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            p => stack.push(p),
        }
    }
    stack.join("/")
}

#[cfg(test)]
mod tests {
    use crate::model::RawImport;

    use super::*;

    fn stub(path: &str, lang: Language, imports: &[&str]) -> FileNode {
        FileNode {
            path: path.to_string(),
            language: lang,
            lines: 10,
            bytes: 100,
            is_entry_point: false,
            symbols: Vec::new(),
            raw_imports: imports
                .iter()
                .map(|s| RawImport {
                    specifier: (*s).to_string(),
                    line: 1,
                    is_mod_decl: false,
                })
                .collect(),
            imports: Vec::new(),
            imported_by: Vec::new(),
            rank: 0.0,
        }
    }

    #[test]
    fn resolves_ts_esm_js_extension_and_detects_cycles() {
        let mut files = vec![
            stub("src/a.ts", Language::TypeScript, &["./b.js"]),
            stub("src/b.ts", Language::TypeScript, &["./a"]),
            stub("src/index.ts", Language::TypeScript, &["./a"]),
        ];
        files[2].is_entry_point = true;
        let (edges, cycles) = resolve_and_rank(&mut files, &RepoMetadata::default());
        assert_eq!(edges.len(), 3);
        assert_eq!(
            cycles,
            vec![vec!["src/a.ts".to_string(), "src/b.ts".to_string()]]
        );
    }
}
