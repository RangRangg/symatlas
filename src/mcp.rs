use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::{Value, json};

use crate::cli::ColorChoice;
use crate::index::{IndexOptions, build_index, find_file, search_symbols};
use crate::model::{Language, RepoIndex, SymbolKind};
use crate::render::{MapRenderOptions, render_inspect, render_llm, render_mermaid, render_search};

const SUPPORTED_PROTOCOLS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];
const DEFAULT_PROTOCOL: &str = "2025-03-26";

pub struct McpServer {
    root: PathBuf,
    display_root: String,
    no_ignore: bool,
    no_cache: bool,
    cached: Option<RepoIndex>,
}

impl McpServer {
    pub fn new(root: PathBuf, display_root: String, no_ignore: bool, no_cache: bool) -> Self {
        Self {
            root,
            display_root,
            no_ignore,
            no_cache,
            cached: None,
        }
    }

    pub fn serve_stdio(&mut self) -> Result<()> {
        let stdin = io::stdin();
        let stdout = io::stdout();
        let reader = BufReader::new(stdin.lock());
        let writer = stdout.lock();
        self.serve_io(reader, writer)
    }

    /// Processes newline-delimited JSON-RPC 2.0 MCP messages over arbitrary streams.
    pub fn serve_io<R: BufRead, W: Write>(&mut self, mut reader: R, mut writer: W) -> Result<()> {
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line)?;
            if n == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            let req: Value = match serde_json::from_str(trimmed) {
                Ok(v) => v,
                Err(err) => {
                    let resp = json_rpc_error(Value::Null, -32700, &format!("Parse error: {err}"));
                    write_line(&mut writer, &resp)?;
                    continue;
                }
            };

            let id = req.get("id").cloned();
            let method = req.get("method").and_then(Value::as_str).unwrap_or("");
            let params = req.get("params").cloned().unwrap_or(Value::Null);

            // JSON-RPC notifications omit `id` and must not receive a response.
            let Some(req_id) = id else {
                continue;
            };

            let response = match method {
                "initialize" => handle_initialize(req_id, &params),
                "ping" => json_rpc_ok(req_id, json!({})),
                "tools/list" => json_rpc_ok(req_id, json!({ "tools": tool_definitions() })),
                "tools/call" => self.handle_tool_call(req_id, &params),
                _ => json_rpc_error(req_id, -32601, &format!("Method not found: {method}")),
            };
            write_line(&mut writer, &response)?;
        }
        Ok(())
    }

    fn get_index(&mut self, refresh: bool, languages: Vec<Language>) -> Result<RepoIndex> {
        if !languages.is_empty() || self.no_cache || refresh || self.cached.is_none() {
            let idx = build_index(
                &self.root,
                self.display_root.clone(),
                &IndexOptions {
                    no_ignore: self.no_ignore,
                    languages: languages.clone(),
                },
            )?;
            if languages.is_empty() && !self.no_cache {
                self.cached = Some(idx.clone());
            }
            return Ok(idx);
        }
        Ok(self.cached.clone().expect("cached index checked above"))
    }

    fn handle_tool_call(&mut self, id: Value, params: &Value) -> Value {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return json_rpc_error(id, -32602, "Missing tool name");
        };
        let args = params
            .get("arguments")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();

        let (text, is_error) = match name {
            "repo_map" => self.call_repo_map(&args),
            "search_symbols" => self.call_search_symbols(&args),
            "file_outline" => self.call_file_outline(&args),
            "dependency_graph" => self.call_dependency_graph(&args),
            _ => (format!("Unknown tool: {name}"), true),
        };

        json_rpc_ok(
            id,
            json!({
                "content": [{ "type": "text", "text": text }],
                "isError": is_error,
            }),
        )
    }

    fn call_repo_map(&mut self, args: &serde_json::Map<String, Value>) -> (String, bool) {
        let max_chars = args
            .get("max_chars")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
            .unwrap_or(8000);
        let max_files = args
            .get("max_files")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
            .unwrap_or(0);
        let focus = args
            .get("focus")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let include_private = args
            .get("include_private")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let refresh = args
            .get("refresh")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let languages = match parse_languages(args.get("language")) {
            Ok(l) => l,
            Err(msg) => return (msg, true),
        };

        let index = match self.get_index(refresh, languages) {
            Ok(i) => i,
            Err(e) => return (format!("Failed to index repository: {e:#}"), true),
        };

        let text = render_llm(
            &index,
            &MapRenderOptions {
                max_chars,
                max_files,
                include_private,
                no_symbols: false,
                no_deps: false,
                focus,
                depth: 2,
            },
        );
        (text, false)
    }

    fn call_search_symbols(&mut self, args: &serde_json::Map<String, Value>) -> (String, bool) {
        let query = args.get("query").and_then(Value::as_str).unwrap_or("");
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map(|v| (v as usize).min(200))
            .unwrap_or(25);
        let include_private = args
            .get("include_private")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let kinds = match parse_kind(args.get("kind")) {
            Ok(k) => k,
            Err(msg) => return (msg, true),
        };

        let index = match self.get_index(false, Vec::new()) {
            Ok(i) => i,
            Err(e) => return (format!("Failed to index repository: {e:#}"), true),
        };

        let hits = search_symbols(&index, query, &kinds, include_private, limit);
        (render_search(&hits, query, ColorChoice::Never), false)
    }

    fn call_file_outline(&mut self, args: &serde_json::Map<String, Value>) -> (String, bool) {
        let Some(req_path) = args.get("path").and_then(Value::as_str) else {
            return ("Missing required argument 'path'.".to_string(), true);
        };
        if !is_safe_relative_path(req_path) {
            return (
                "Path must stay inside the repository root.".to_string(),
                true,
            );
        }
        let include_private = args
            .get("include_private")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let index = match self.get_index(false, Vec::new()) {
            Ok(i) => i,
            Err(e) => return (format!("Failed to index repository: {e:#}"), true),
        };

        match find_file(&index, req_path) {
            Some(file) => (
                render_inspect(file, include_private, ColorChoice::Never),
                false,
            ),
            None => (
                format!(
                    "File '{req_path}' is not in the index (missing, ignored, or unsupported language)."
                ),
                true,
            ),
        }
    }

    fn call_dependency_graph(&mut self, args: &serde_json::Map<String, Value>) -> (String, bool) {
        let focus = args
            .get("focus")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let depth = args
            .get("depth")
            .and_then(Value::as_u64)
            .map(|v| (v as usize).min(6))
            .unwrap_or(2);
        let max_files = args
            .get("max_files")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
            .unwrap_or(40);
        let format = args
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("mermaid");

        let index = match self.get_index(false, Vec::new()) {
            Ok(i) => i,
            Err(e) => return (format!("Failed to index repository: {e:#}"), true),
        };

        let opts = MapRenderOptions {
            max_chars: 0,
            max_files,
            include_private: false,
            no_symbols: true,
            no_deps: false,
            focus,
            depth,
        };

        match format {
            "mermaid" => (render_mermaid(&index, &opts), false),
            "text" => (render_llm(&index, &opts), false),
            _ => ("format must be 'mermaid' or 'text'.".to_string(), true),
        }
    }
}

fn handle_initialize(id: Value, params: &Value) -> Value {
    let requested = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_PROTOCOL);
    let version = if SUPPORTED_PROTOCOLS.contains(&requested) {
        requested
    } else {
        DEFAULT_PROTOCOL
    };
    json_rpc_ok(
        id,
        json!({
            "protocolVersion": version,
            "capabilities": {
                "tools": { "listChanged": false }
            },
            "serverInfo": {
                "name": "symatlas",
                "version": env!("CARGO_PKG_VERSION")
            },
            "instructions": "Call repo_map first for a compact codebase overview, then search_symbols or file_outline before reading full files."
        }),
    )
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "repo_map",
            "description": "Return a ranked summary of entry points, exported symbols, and internal imports bounded by max_chars.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "max_chars": { "type": "integer", "description": "Approximate character limit (default 8000)." },
                    "max_files": { "type": "integer", "description": "Maximum files to include (0 for all)." },
                    "focus": { "type": "string", "description": "Optional path substring to center the map on." },
                    "language": { "type": "string", "enum": ["rust", "typescript", "javascript", "python", "go"] },
                    "include_private": { "type": "boolean" },
                    "refresh": { "type": "boolean", "description": "Re-scan files on disk before building the map." }
                }
            }
        },
        {
            "name": "search_symbols",
            "description": "Search indexed symbols by case-insensitive substring and optional kind.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "kind": { "type": "string", "enum": ["fn", "method", "struct", "enum", "trait", "class", "interface", "type", "const", "var", "mod"] },
                    "include_private": { "type": "boolean" },
                    "limit": { "type": "integer", "description": "Maximum results (default 25, max 200)." }
                },
                "required": ["query"]
            }
        },
        {
            "name": "file_outline",
            "description": "List symbols, imports, and reverse dependents for one repository-relative file.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Repository-relative file path." },
                    "include_private": { "type": "boolean" }
                },
                "required": ["path"]
            }
        },
        {
            "name": "dependency_graph",
            "description": "Return internal file dependency edges as Mermaid flowchart or compact text.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "focus": { "type": "string", "description": "Optional path substring to scope the graph." },
                    "depth": { "type": "integer", "description": "Hop depth around focus (default 2, max 6)." },
                    "max_files": { "type": "integer", "description": "Maximum ranked files to include (default 40)." },
                    "format": { "type": "string", "enum": ["mermaid", "text"] }
                }
            }
        }
    ])
}

fn is_safe_relative_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return false;
    }
    let posix = trimmed.replace('\\', "/");
    if Path::new(trimmed).is_absolute() || posix.contains(':') {
        return false;
    }
    !posix.split('/').any(|seg| seg == "..")
}

fn parse_languages(val: Option<&Value>) -> Result<Vec<Language>, String> {
    let Some(v) = val else {
        return Ok(Vec::new());
    };
    let Some(s) = v.as_str() else {
        return Err("language must be a string.".to_string());
    };
    let lang = match s.to_ascii_lowercase().as_str() {
        "rust" | "rs" => Language::Rust,
        "typescript" | "ts" => Language::TypeScript,
        "javascript" | "js" => Language::JavaScript,
        "python" | "py" => Language::Python,
        "go" => Language::Go,
        other => return Err(format!("unsupported language '{other}'.")),
    };
    Ok(vec![lang])
}

fn parse_kind(val: Option<&Value>) -> Result<Vec<SymbolKind>, String> {
    let Some(v) = val else {
        return Ok(Vec::new());
    };
    let Some(s) = v.as_str() else {
        return Err("kind must be a string.".to_string());
    };
    let kind = match s.to_ascii_lowercase().as_str() {
        "fn" | "function" => SymbolKind::Fn,
        "method" => SymbolKind::Method,
        "struct" => SymbolKind::Struct,
        "enum" => SymbolKind::Enum,
        "trait" => SymbolKind::Trait,
        "class" => SymbolKind::Class,
        "interface" => SymbolKind::Interface,
        "type" => SymbolKind::Type,
        "const" => SymbolKind::Const,
        "var" => SymbolKind::Var,
        "mod" => SymbolKind::Mod,
        other => return Err(format!("unsupported symbol kind '{other}'.")),
    };
    Ok(vec![kind])
}

fn json_rpc_ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn json_rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn write_line<W: Write>(writer: &mut W, value: &Value) -> io::Result<()> {
    let encoded = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string());
    writer.write_all(encoded.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Cursor;

    use tempfile::tempdir;

    use super::*;

    #[test]
    fn serves_initialize_tools_list_and_blocks_traversal() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/lib.rs"), "pub fn greet() {}\n").unwrap();

        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-03-26\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\",\"params\":{}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"file_outline\",\"arguments\":{\"path\":\"../secret.txt\"}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"search_symbols\",\"arguments\":{\"query\":\"greet\"}}}\n"
        );
        let mut srv = McpServer::new(dir.path().to_path_buf(), "demo".to_string(), false, false);
        let mut out = Vec::new();
        srv.serve_io(Cursor::new(input.as_bytes()), &mut out)
            .unwrap();

        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0]["result"]["serverInfo"]["name"], "symatlas");
        assert_eq!(lines[1]["result"]["tools"].as_array().unwrap().len(), 4);
        assert_eq!(lines[2]["result"]["isError"], true);
        assert_eq!(lines[3]["result"]["isError"], false);
        assert!(
            lines[3]["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("greet")
        );
    }
}
