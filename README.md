# symatlas

`symatlas` is a Rust CLI and stdio Model Context Protocol (MCP) server that maps a repository's entry points, exported symbols, and internal dependency graph. It indexes source files in parallel with `std::thread::scope`, ranks files by PageRank centrality, detects circular dependencies, and formats compact output for humans and AI coding agents.

## Example output

Actual output captured from the `0.1.0` release binary inspecting its own repository (10 files, 4,333 lines):

```sh
symatlas map . --format summary
```

```text
symatlas 0.1.0  .  (10 files, 4,333 lines, 25 edges, 7 ms)
----------------------------------------------------------------------------
 RANK   IN  OUT  SYMS  LINES  LANG        PATH
 1.00    8    0    11    161  rust        src/model.rs
 0.29    0    7     7      7  rust        src/lib.rs (entry)
 0.29    0    5     0    153  rust        src/main.rs (entry)
 0.28    4    1     9    163  rust        src/cli.rs
 0.28    3    1     6    498  rust        src/graph.rs
 0.22    3    3     5    440  rust        src/index.rs
 0.22    3    3     6    485  rust        src/render.rs
 0.22    2    1     2   1688  rust        src/parser.rs
 0.18    2    4     4    479  rust        src/mcp.rs
 0.14    0    0     0    259  rust        tests/integration.rs
```

Compact map for an LLM prompt (`--format llm`, default):

```sh
symatlas map . --format llm --max-files 2
```

```text
# Repo map: .
files: 10 | lines: 4,333 | public symbols: 50 | internal edges: 25 | cycles: 0 | languages: rust(10)
entry points: src/lib.rs, src/main.rs

files (ranked by dependency centrality):

src/model.rs [rust, 161L, in:8, out:0]
  L11   enum Language  | pub enum Language
  L23   method Language.from_extension  | pub fn from_extension(ext: &str) -> Option<Self>
  L51   enum SymbolKind  | pub enum SymbolKind
  L85   enum Visibility  | pub enum Visibility
  L91   struct Symbol  | pub struct Symbol
  L102  struct RawImport  | pub struct RawImport
  L109  struct FileNode  | pub struct FileNode
  L123  struct DependencyEdge  | pub struct DependencyEdge
  L129  struct RepoStats  | pub struct RepoStats
  L140  struct RepoIndex  | pub struct RepoIndex
  L151  struct SearchHit  | pub struct SearchHit

src/lib.rs [rust, entry, 7L, in:0, out:7]
  L1    mod cli  | pub mod cli
  L2    mod graph  | pub mod graph
  L3    mod index  | pub mod index
  L4    mod mcp  | pub mod mcp
  L5    mod model  | pub mod model
  L6    mod parser  | pub mod parser
  L7    mod render  | pub mod render
  -> src/cli.rs, src/graph.rs, src/index.rs, src/mcp.rs, src/model.rs, src/parser.rs, src/render.rs

... omitted 8 lower-ranked file(s) (pass --max-files 0 to show all).
```

Mermaid dependency graph (`--format mermaid`):

```sh
symatlas map . --format mermaid --max-files 6
```

```mermaid
flowchart LR
  n0["src/cli.rs"]
  n1["src/graph.rs"]
  n2["src/index.rs"]
  n3(["src/lib.rs"])
  n4(["src/main.rs"])
  n5["src/model.rs"]
  n0 --> n5
  n1 --> n5
  n2 --> n1
  n2 --> n5
  n3 --> n0
  n3 --> n1
  n3 --> n2
  n3 --> n5
  n4 --> n0
  n4 --> n2
  n4 --> n5
```

Inspecting a single file's outline and reverse dependents:

```sh
symatlas inspect src/graph.rs
```

```text
src/graph.rs  [rust, 498 lines, rank 0.28]

Symbols
  L9     struct     pub struct RepoMetadata
  L18    fn         pub fn resolve_and_rank(
  L204   fn         pub fn focus_neighborhood(files: &[FileNode], focus: &str, depth: usize) -> BTreeSet<usize>
  L422   fn         pub fn parent_posix(path: &str) -> &str
  L426   fn         pub fn file_stem(path: &str) -> &str
  L431   fn         pub fn join_posix(dir: &str, child: &str) -> String

Imports
  -> src/model.rs

Imported by
  <- src/index.rs
  <- src/lib.rs
  <- src/render.rs
```

## Parser design and trade-offs

`symatlas` uses a pure-Rust, zero-C-dependency structural lexer and parser (`src/parser.rs`) rather than `tree-sitter` C grammars, so it builds with `cargo` alone without a C compiler (`cc`, `cl.exe`, or `gcc`).

It strips line comments, block comments (including nested `/* /* */ */` comments in Rust), string literals, Rust raw strings (`r#"..."#`), JS/TS template and regex literals, Go raw strings, and Python triple-quoted strings before tracking brace depth, indentation, attributes, and lifetimes. In Rust, `#[cfg(test)] mod tests { ... }` blocks are skipped so unit test helpers do not clutter the map.

Because it is not a full compiler or type checker, it does not expand Rust macros, follow dynamic `require()` expressions with computed strings, resolve TypeScript `tsconfig.json` path aliases, or inspect languages outside the supported set below.

## Supported languages

| Language | Extensions | Extracted symbols | Import resolution |
| --- | --- | --- | --- |
| Rust | `.rs` | `fn`, `method`, `struct`, `enum`, `trait`, `type`, `const`, `static`, `mod` | `mod foo;`, `use crate::...`, `super::...`, `self::...`, and local crate names from `Cargo.toml` |
| TypeScript | `.ts`, `.tsx`, `.mts`, `.cts` | `function`, `class`, `method`, `interface`, `type`, `enum`, arrow `const`, `export { ... }` | Relative `import`/`export ... from`, `require()`, dynamic `import()` (maps ESM `.js` specifiers back to `.ts`) |
| JavaScript | `.js`, `.jsx`, `.mjs`, `.cjs` | Same as TypeScript | Same as TypeScript |
| Python | `.py`, `.pyi` | `class`, `def`, `method`, uppercase `CONST` (`_` prefix treated as private) | `import a.b` and `from ... import` (including relative leading dots and `src/` layout) |
| Go | `.go` | `func`, receiver `method`, `struct`, `interface`, `type`, `const`, `var` (uppercase = exported) | Single and grouped `import (...)` resolved against `module` paths in `go.mod` |

## Install

Requires Rust 1.85 or newer (no C toolchain required).

```sh
git clone https://github.com/RangRangg/symatlas.git
cd symatlas
cargo install --path .
```

Or build a release binary:

```sh
cargo build --release
./target/release/symatlas --help
```

## CLI usage

```sh
# Ranked LLM-compact map (default format)
symatlas map .

# Fit the map into a character budget
symatlas map . --max-chars 6000

# Restrict to specific languages or include private symbols
symatlas map . --lang rust --lang ts --include-private

# Focus on a file and its 2-hop dependency neighborhood as Mermaid
symatlas map . --format mermaid --focus src/graph.rs --depth 2

# Table summary sorted by PageRank centrality
symatlas map . --format summary

# Full machine-readable index (files, symbols, edges, cycles, stats)
symatlas map . --format json

# Fail CI (exit code 1) if circular internal dependencies are detected
symatlas map . --format summary --fail-on-cycles

# Search symbols by case-insensitive substring and optional kind
symatlas search resolve . --kind fn

# Inspect one file's symbols, imports, and reverse dependents
symatlas inspect src/graph.rs .
```

Common build and dependency folders (`.git`, `node_modules`, `target`, `dist`, `build`, `.next`, `.venv`, `__pycache__`, `vendor`) and `.gitignore` entries are skipped by default. Pass `--no-ignore` to include ignored files.

## MCP server

Run `symatlas mcp [PATH]` to expose a read-only Model Context Protocol (JSON-RPC 2.0 over newline-delimited stdio) server for the given repository. Paths passed to tools are validated to stay inside the repository root (rejecting absolute paths, drive prefixes, and `..` segments).

Example `.mcp.json` configuration:

```json
{
  "mcpServers": {
    "symatlas": {
      "command": "symatlas",
      "args": ["mcp", "."]
    }
  }
}
```

Pass `--no-cache` to re-scan the repository on every tool call instead of reusing the in-memory index (callers can also pass `"refresh": true` to `repo_map`).

### Exposed tools

Measured live with [`ctxdu`](https://github.com/RangRangg/ctxdu) (`ctxdu --probe-mcp`, `o200k_base` tokenizer), all four tool schemas total **414 tokens** (0.2% of a 200,000-token reference window):

| Tool | Schema tokens (`o200k_base`) | Purpose |
| --- | ---: | --- |
| `repo_map` | 144 | Ranked entry points, exported symbols, and internal imports bounded by `max_chars` |
| `dependency_graph` | 107 | Internal dependency edges as Mermaid flowchart or compact text, scoped by `focus` and `depth` |
| `search_symbols` | 103 | Case-insensitive substring search with optional `kind`, `include_private`, and `limit` |
| `file_outline` | 60 | Symbols, imports, and reverse dependents for a single repository-relative file |

Supported MCP methods: `initialize` (protocol versions `2024-11-05`, `2025-03-26`, `2025-06-18`), `notifications/initialized`, `ping`, `tools/list`, and `tools/call`.

## Exit codes

- `0`: command succeeded (or MCP server exited cleanly on stdin EOF).
- `1`: `map --fail-on-cycles` detected at least one cycle, or `inspect` target file was not found in the index.
- `2`: invalid arguments or missing target directory.

## Companion tools

- [ctxdu](https://github.com/RangRangg/ctxdu): inspect token overhead across AI coding agent rules, skills, and MCP server schemas.
- [cmdfence](https://github.com/RangRangg/cmdfence): command policy wrapper, streaming secret redactor, and JSONL audit log for AI coding agents.

## License

MIT. See [LICENSE](LICENSE).
