use std::collections::BTreeSet;

use crate::model::{Language, RawImport, Symbol, SymbolKind, Visibility};

#[derive(Debug, Default)]
pub struct ParsedFile {
    pub symbols: Vec<Symbol>,
    pub raw_imports: Vec<RawImport>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokKind {
    Ident,
    Str,
    Sym,
    Newline,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokKind,
    text: String,
    line: usize,
    col: usize,
}

pub fn parse_source(src: &str, lang: Language) -> ParsedFile {
    let raw_lines: Vec<&str> = src.lines().collect();
    let tokens = tokenize(src, lang);
    match lang {
        Language::Rust => parse_rust(&tokens, &raw_lines),
        Language::TypeScript | Language::JavaScript => parse_ts_js(&tokens, &raw_lines),
        Language::Python => parse_python(&tokens, &raw_lines),
        Language::Go => parse_go(&tokens, &raw_lines),
    }
}

/// Lexes source code while stripping comments and preserving string payloads and line numbers.
fn tokenize(src: &str, lang: Language) -> Vec<Token> {
    let chars: Vec<char> = src.chars().collect();
    let n = chars.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut col = 0usize;
    let mut out = Vec::new();
    let keep_newlines = matches!(lang, Language::Python);
    let is_rust = lang == Language::Rust;
    let is_python = lang == Language::Python;
    let is_js = matches!(lang, Language::TypeScript | Language::JavaScript);
    let is_go = lang == Language::Go;

    let mut prev_sig = None::<(&'static str, TokKind)>;

    while i < n {
        let ch = chars[i];

        if ch == '\n' {
            if keep_newlines {
                out.push(Token {
                    kind: TokKind::Newline,
                    text: String::new(),
                    line,
                    col,
                });
            }
            line += 1;
            col = 0;
            i += 1;
            continue;
        }
        if ch.is_whitespace() {
            col += if ch == '\t' { 4 } else { 1 };
            i += 1;
            continue;
        }

        if is_python && ch == '#' {
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }

        if !is_python && ch == '/' && i + 1 < n && chars[i + 1] == '/' {
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }

        if !is_python && ch == '/' && i + 1 < n && chars[i + 1] == '*' {
            i += 2;
            col += 2;
            let mut depth = 1usize;
            while i < n && depth > 0 {
                if chars[i] == '\n' {
                    line += 1;
                    col = 0;
                    i += 1;
                } else if is_rust && chars[i] == '/' && i + 1 < n && chars[i + 1] == '*' {
                    depth += 1;
                    i += 2;
                    col += 2;
                } else if chars[i] == '*' && i + 1 < n && chars[i + 1] == '/' {
                    depth -= 1;
                    i += 2;
                    col += 2;
                } else {
                    i += 1;
                    col += 1;
                }
            }
            continue;
        }

        // Skip JS/TS regex literals so braces inside `/foo{1,2}/` do not skew brace depth.
        if is_js && ch == '/' && may_start_regex(prev_sig) {
            let start_i = i;
            i += 1;
            col += 1;
            let mut in_class = false;
            let mut closed = false;
            while i < n && chars[i] != '\n' {
                if chars[i] == '\\' && i + 1 < n {
                    i += 2;
                    col += 2;
                } else if chars[i] == '[' {
                    in_class = true;
                    i += 1;
                    col += 1;
                } else if chars[i] == ']' {
                    in_class = false;
                    i += 1;
                    col += 1;
                } else if chars[i] == '/' && !in_class {
                    i += 1;
                    col += 1;
                    while i < n && chars[i].is_ascii_alphabetic() {
                        i += 1;
                        col += 1;
                    }
                    closed = true;
                    break;
                } else {
                    i += 1;
                    col += 1;
                }
            }
            if closed {
                prev_sig = Some(("re", TokKind::Str));
                continue;
            }
            i = start_i;
        }

        // Rust raw strings: r"...", r#"..."#, br#"..."#, cr#"..."#.
        if is_rust
            && let Some((end_i, end_line, end_col)) = try_rust_raw_string(&chars, i, line, col)
        {
            out.push(Token {
                kind: TokKind::Str,
                text: String::new(),
                line,
                col,
            });
            i = end_i;
            line = end_line;
            col = end_col;
            prev_sig = Some(("s", TokKind::Str));
            continue;
        }

        // Python triple-quoted strings and prefixed quotes.
        if is_python
            && let Some(quote_offset) = python_string_prefix_len(&chars, i)
            && i + quote_offset < n
        {
            let q = chars[i + quote_offset];
            if q == '"' || q == '\'' {
                let start_line = line;
                let start_col = col;
                i += quote_offset;
                col += quote_offset;
                let is_triple = i + 2 < n && chars[i + 1] == q && chars[i + 2] == q;
                let val = consume_quoted(&chars, &mut i, &mut line, &mut col, q, is_triple, true);
                out.push(Token {
                    kind: TokKind::Str,
                    text: val,
                    line: start_line,
                    col: start_col,
                });
                prev_sig = Some(("s", TokKind::Str));
                continue;
            }
        }

        if ch == '"' || (ch == '\'' && !is_rust && !is_go) {
            let start_line = line;
            let start_col = col;
            let val = consume_quoted(&chars, &mut i, &mut line, &mut col, ch, false, true);
            out.push(Token {
                kind: TokKind::Str,
                text: val,
                line: start_line,
                col: start_col,
            });
            prev_sig = Some(("s", TokKind::Str));
            continue;
        }

        if (is_js || is_go) && ch == '`' {
            let start_line = line;
            let start_col = col;
            let val = consume_quoted(&chars, &mut i, &mut line, &mut col, '`', false, is_js);
            out.push(Token {
                kind: TokKind::Str,
                text: val,
                line: start_line,
                col: start_col,
            });
            prev_sig = Some(("s", TokKind::Str));
            continue;
        }

        // Distinguish Rust/Go char literals from Rust lifetimes such as `'a` or `'static`.
        if (is_rust || is_go) && ch == '\'' {
            if i + 2 < n && chars[i + 1] == '\\' {
                i += 2;
                col += 2;
                while i < n && chars[i] != '\'' && chars[i] != '\n' {
                    i += 1;
                    col += 1;
                }
                if i < n && chars[i] == '\'' {
                    i += 1;
                    col += 1;
                }
                prev_sig = Some(("c", TokKind::Str));
                continue;
            } else if i + 2 < n && chars[i + 2] == '\'' && chars[i + 1] != '\n' {
                i += 3;
                col += 3;
                prev_sig = Some(("c", TokKind::Str));
                continue;
            } else {
                // Lifetime marker: advance past `'` and optional identifier.
                i += 1;
                col += 1;
                while i < n && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                    col += 1;
                }
                continue;
            }
        }

        if ch.is_alphabetic() || ch == '_' || (is_js && ch == '$') {
            let start_col = col;
            let mut text = String::new();
            while i < n
                && (chars[i].is_alphanumeric() || chars[i] == '_' || (is_js && chars[i] == '$'))
            {
                text.push(chars[i]);
                i += 1;
                col += 1;
            }
            if is_rust && text == "b" && i < n && chars[i] == '"' {
                let _ = consume_quoted(&chars, &mut i, &mut line, &mut col, '"', false, true);
                out.push(Token {
                    kind: TokKind::Str,
                    text: String::new(),
                    line,
                    col: start_col,
                });
                prev_sig = Some(("s", TokKind::Str));
                continue;
            }
            prev_sig = Some((
                if text == "return" || text == "throw" || text == "case" {
                    "kw"
                } else {
                    "id"
                },
                TokKind::Ident,
            ));
            out.push(Token {
                kind: TokKind::Ident,
                text,
                line,
                col: start_col,
            });
            continue;
        }

        if ch.is_ascii_digit() {
            while i < n && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '.')
            {
                i += 1;
                col += 1;
            }
            prev_sig = Some(("num", TokKind::Ident));
            continue;
        }

        let start_col = col;
        let sym = if i + 1 < n {
            match (ch, chars[i + 1]) {
                (':', ':') => Some("::"),
                ('=', '>') => Some("=>"),
                ('-', '>') => Some("->"),
                ('=', '=') => Some("=="),
                ('!', '=') => Some("!="),
                (':', '=') => Some(":="),
                _ => None,
            }
        } else {
            None
        };
        let (text, step) = match sym {
            Some(s) => (s.to_string(), 2),
            None => (ch.to_string(), 1),
        };
        i += step;
        col += step;
        prev_sig = Some((classify_sym(&text), TokKind::Sym));
        out.push(Token {
            kind: TokKind::Sym,
            text,
            line,
            col: start_col,
        });
    }

    out
}

fn classify_sym(s: &str) -> &'static str {
    match s {
        ")" | "]" | "}" => "close",
        _ => "op",
    }
}

fn may_start_regex(prev: Option<(&'static str, TokKind)>) -> bool {
    matches!(
        prev,
        None | Some(("kw", TokKind::Ident)) | Some(("op", TokKind::Sym))
    )
}

fn try_rust_raw_string(
    chars: &[char],
    start: usize,
    mut line: usize,
    mut col: usize,
) -> Option<(usize, usize, usize)> {
    let n = chars.len();
    let mut i = start;
    if i < n && (chars[i] == 'b' || chars[i] == 'c') {
        i += 1;
        col += 1;
    }
    if i >= n || chars[i] != 'r' {
        return None;
    }
    i += 1;
    col += 1;
    let mut hashes = 0usize;
    while i < n && chars[i] == '#' {
        hashes += 1;
        i += 1;
        col += 1;
    }
    if i >= n || chars[i] != '"' {
        return None;
    }
    i += 1;
    col += 1;
    while i < n {
        if chars[i] == '\n' {
            line += 1;
            col = 0;
            i += 1;
        } else if chars[i] == '"' {
            let mut matched = 0usize;
            while matched < hashes && i + 1 + matched < n && chars[i + 1 + matched] == '#' {
                matched += 1;
            }
            if matched == hashes {
                return Some((i + 1 + hashes, line, col + 1 + hashes));
            }
            i += 1;
            col += 1;
        } else {
            i += 1;
            col += 1;
        }
    }
    Some((n, line, col))
}

fn python_string_prefix_len(chars: &[char], start: usize) -> Option<usize> {
    let c0 = *chars.get(start)?;
    if c0 == '"' || c0 == '\'' {
        return Some(0);
    }
    let is_p = |c: char| matches!(c.to_ascii_lowercase(), 'r' | 'f' | 'b' | 'u');
    if is_p(c0)
        && let Some(&c1) = chars.get(start + 1)
    {
        if c1 == '"' || c1 == '\'' {
            return Some(1);
        }
        if is_p(c1) && matches!(chars.get(start + 2), Some('"' | '\'')) {
            return Some(2);
        }
    }
    None
}

fn consume_quoted(
    chars: &[char],
    i: &mut usize,
    line: &mut usize,
    col: &mut usize,
    quote: char,
    triple: bool,
    allow_escape: bool,
) -> String {
    let n = chars.len();
    let delim = if triple { 3 } else { 1 };
    *i += delim;
    *col += delim;
    let mut val = String::new();
    while *i < n {
        let ch = chars[*i];
        if allow_escape && ch == '\\' && *i + 1 < n {
            if chars[*i + 1] == '\n' {
                *line += 1;
                *col = 0;
            } else {
                val.push(chars[*i + 1]);
                *col += 2;
            }
            *i += 2;
            continue;
        }
        if ch == '\n' {
            *line += 1;
            *col = 0;
            *i += 1;
            if !triple && quote != '`' {
                break;
            }
            continue;
        }
        if ch == quote
            && (!triple || (*i + 2 < n && chars[*i + 1] == quote && chars[*i + 2] == quote))
        {
            *i += delim;
            *col += delim;
            break;
        }
        // Only retain short single-line string contents needed for import specifiers.
        if !triple && val.len() < 256 {
            val.push(ch);
        }
        *i += 1;
        *col += 1;
    }
    val
}

#[derive(Debug, Clone)]
enum RustScope {
    Mod,
    Impl(String),
    Trait(String),
    Skip,
}

fn parse_rust(tokens: &[Token], raw_lines: &[&str]) -> ParsedFile {
    let mut out = ParsedFile::default();
    let n = tokens.len();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut scopes: Vec<(usize, RustScope)> = Vec::new();
    let mut pending_cfg_test = false;

    while i < n {
        let tok = &tokens[i];
        if tok.kind == TokKind::Sym && tok.text == "#" {
            let mut attr_text = String::new();
            i += 1;
            if i < n && tokens[i].text == "!" {
                i += 1;
            }
            if i < n && tokens[i].text == "[" {
                let mut bdepth = 0usize;
                while i < n {
                    if tokens[i].text == "[" {
                        bdepth += 1;
                    } else if tokens[i].text == "]" {
                        bdepth -= 1;
                        i += 1;
                        if bdepth == 0 {
                            break;
                        }
                        continue;
                    }
                    attr_text.push_str(&tokens[i].text);
                    i += 1;
                }
            }
            if attr_text.contains("cfg(test)") {
                pending_cfg_test = true;
            }
            continue;
        }

        if tok.text == "{" {
            depth += 1;
            i += 1;
            continue;
        }
        if tok.text == "}" {
            while scopes.last().is_some_and(|(d, _)| *d >= depth) {
                scopes.pop();
            }
            depth = depth.saturating_sub(1);
            i += 1;
            continue;
        }

        if scopes.iter().any(|(_, s)| matches!(s, RustScope::Skip)) {
            i += 1;
            continue;
        }

        let in_trait = scopes
            .last()
            .is_some_and(|(d, s)| *d == depth && matches!(s, RustScope::Trait(_)));
        let active_parent = scopes.last().and_then(|(d, s)| {
            if *d == depth {
                match s {
                    RustScope::Impl(name) | RustScope::Trait(name) => Some(name.clone()),
                    RustScope::Mod | RustScope::Skip => None,
                }
            } else {
                None
            }
        });
        let at_item_depth = depth == 0
            || scopes
                .last()
                .is_some_and(|(d, s)| *d == depth && matches!(s, RustScope::Mod));

        let mut vis = if in_trait {
            Visibility::Public
        } else {
            Visibility::Private
        };
        let mut cursor = i;
        let mut saw_pub = false;
        if is_ident(&tokens[cursor], "pub") {
            vis = Visibility::Public;
            saw_pub = true;
            cursor += 1;
            if cursor < n && tokens[cursor].text == "(" {
                cursor = skip_balanced(tokens, cursor, "(", ")");
            }
        }

        while cursor < n
            && (is_ident(&tokens[cursor], "async")
                || is_ident(&tokens[cursor], "unsafe")
                || is_ident(&tokens[cursor], "default"))
        {
            cursor += 1;
        }
        if cursor < n
            && is_ident(&tokens[cursor], "const")
            && cursor + 1 < n
            && (is_ident(&tokens[cursor + 1], "fn") || is_ident(&tokens[cursor + 1], "unsafe"))
        {
            cursor += 1;
            if cursor < n && is_ident(&tokens[cursor], "unsafe") {
                cursor += 1;
            }
        }
        if cursor < n && is_ident(&tokens[cursor], "extern") {
            cursor += 1;
            if cursor < n && tokens[cursor].kind == TokKind::Str {
                cursor += 1;
            }
        }

        if cursor >= n {
            break;
        }

        let kw = &tokens[cursor];
        if kw.kind == TokKind::Ident && at_item_depth && kw.text == "use" {
            let line = kw.line;
            cursor += 1;
            let (paths, next_i) = collect_rust_use_paths(tokens, cursor);
            for p in paths {
                out.raw_imports.push(RawImport {
                    specifier: p,
                    line,
                    is_mod_decl: false,
                });
            }
            pending_cfg_test = false;
            i = next_i;
            continue;
        }

        if kw.kind == TokKind::Ident
            && at_item_depth
            && kw.text == "mod"
            && cursor + 1 < n
            && tokens[cursor + 1].kind == TokKind::Ident
        {
            let name_tok = &tokens[cursor + 1];
            let name = name_tok.text.clone();
            let line = name_tok.line;
            let next = cursor + 2;
            if pending_cfg_test && next < n && tokens[next].text == "{" {
                depth += 1;
                scopes.push((depth, RustScope::Skip));
                pending_cfg_test = false;
                i = next + 1;
                continue;
            }
            if next < n && tokens[next].text == ";" {
                out.raw_imports.push(RawImport {
                    specifier: name.clone(),
                    line,
                    is_mod_decl: true,
                });
                if saw_pub {
                    out.symbols.push(Symbol {
                        name,
                        kind: SymbolKind::Mod,
                        visibility: vis,
                        line,
                        signature: extract_signature(raw_lines, line, '{'),
                        parent: None,
                    });
                }
                pending_cfg_test = false;
                i = next + 1;
                continue;
            }
            if next < n && tokens[next].text == "{" {
                out.symbols.push(Symbol {
                    name: name.clone(),
                    kind: SymbolKind::Mod,
                    visibility: vis,
                    line,
                    signature: extract_signature(raw_lines, line, '{'),
                    parent: None,
                });
                depth += 1;
                scopes.push((depth, RustScope::Mod));
                pending_cfg_test = false;
                i = next + 1;
                continue;
            }
        }

        if kw.kind == TokKind::Ident && at_item_depth && kw.text == "impl" {
            let (target, brace_i) = parse_rust_impl_target(tokens, cursor + 1);
            if let Some(bi) = brace_i {
                depth += 1;
                if let Some(name) = target {
                    scopes.push((depth, RustScope::Impl(name)));
                }
                pending_cfg_test = false;
                i = bi + 1;
                continue;
            }
        }

        if kw.kind == TokKind::Ident && (at_item_depth || active_parent.is_some()) {
            let maybe_kind = match kw.text.as_str() {
                "fn" => Some(if active_parent.is_some() {
                    SymbolKind::Method
                } else {
                    SymbolKind::Fn
                }),
                "struct" if at_item_depth => Some(SymbolKind::Struct),
                "enum" if at_item_depth => Some(SymbolKind::Enum),
                "trait" if at_item_depth => Some(SymbolKind::Trait),
                "type" if at_item_depth => Some(SymbolKind::Type),
                "const" if at_item_depth => Some(SymbolKind::Const),
                "static" if at_item_depth => Some(SymbolKind::Var),
                _ => None,
            };

            if let Some(kind) = maybe_kind {
                let mut name_i = cursor + 1;
                if kind == SymbolKind::Var && name_i < n && is_ident(&tokens[name_i], "mut") {
                    name_i += 1;
                }
                if name_i < n
                    && tokens[name_i].kind == TokKind::Ident
                    && !is_rust_keyword(&tokens[name_i].text)
                {
                    let name = tokens[name_i].text.clone();
                    let line = kw.line;
                    out.symbols.push(Symbol {
                        name: name.clone(),
                        kind,
                        visibility: vis,
                        line,
                        signature: extract_signature(raw_lines, line, '{'),
                        parent: active_parent.clone(),
                    });
                    if kind == SymbolKind::Trait
                        && let Some(bi) = find_next_sym_before(tokens, name_i + 1, "{", ";")
                    {
                        depth += 1;
                        scopes.push((depth, RustScope::Trait(name)));
                        pending_cfg_test = false;
                        i = bi + 1;
                        continue;
                    }
                    pending_cfg_test = false;
                    i = name_i + 1;
                    continue;
                }
            }
        }

        pending_cfg_test = false;
        i += 1;
    }

    out
}

fn collect_rust_use_paths(tokens: &[Token], mut i: usize) -> (Vec<String>, usize) {
    let n = tokens.len();
    let mut stmt = Vec::new();
    while i < n {
        if tokens[i].text == ";" {
            i += 1;
            break;
        }
        stmt.push(&tokens[i]);
        i += 1;
    }
    let mut results = Vec::new();
    expand_rust_use_group(&stmt, "", &mut results);
    (results, i)
}

fn expand_rust_use_group(tokens: &[&Token], prefix: &str, out: &mut Vec<String>) {
    let mut current = String::new();
    let mut i = 0;
    while i < tokens.len() {
        let t = tokens[i];
        if t.text == "{" {
            let mut depth = 1usize;
            let start = i + 1;
            i += 1;
            while i < tokens.len() && depth > 0 {
                if tokens[i].text == "{" {
                    depth += 1;
                } else if tokens[i].text == "}" {
                    depth -= 1;
                }
                i += 1;
            }
            let end = i.saturating_sub(1);
            let combined = join_rust_path(prefix, &current);
            expand_rust_use_group(&tokens[start..end], &combined, out);
            current.clear();
            continue;
        }
        if t.text == "," {
            push_rust_use_leaf(prefix, &current, out);
            current.clear();
            i += 1;
            continue;
        }
        if is_ident(t, "as") {
            push_rust_use_leaf(prefix, &current, out);
            current.clear();
            i += 2;
            continue;
        }
        current.push_str(&t.text);
        i += 1;
    }
    push_rust_use_leaf(prefix, &current, out);
}

fn push_rust_use_leaf(prefix: &str, leaf: &str, out: &mut Vec<String>) {
    let trimmed = leaf.trim_matches(':');
    if trimmed.is_empty() {
        return;
    }
    let full = if trimmed == "self" {
        prefix.trim_matches(':').to_string()
    } else {
        join_rust_path(prefix, trimmed)
    };
    if !full.is_empty() && !full.ends_with('*') {
        out.push(full);
    } else if let Some(base) = full.strip_suffix("::*") {
        out.push(base.to_string());
    }
}

fn join_rust_path(a: &str, b: &str) -> String {
    let a = a.trim_matches(':');
    let b = b.trim_matches(':');
    match (a.is_empty(), b.is_empty()) {
        (true, _) => b.to_string(),
        (_, true) => a.to_string(),
        _ => format!("{a}::{b}"),
    }
}

fn parse_rust_impl_target(tokens: &[Token], mut i: usize) -> (Option<String>, Option<usize>) {
    let n = tokens.len();
    let mut header: Vec<&Token> = Vec::new();
    let mut angle = 0usize;
    let mut for_idx = None;
    while i < n {
        if tokens[i].text == "<" {
            angle += 1;
        } else if tokens[i].text == ">" {
            angle = angle.saturating_sub(1);
        } else if angle == 0 && tokens[i].text == "{" {
            let slice = match for_idx {
                Some(fi) => &header[fi + 1..],
                None => &header[..],
            };
            let target = slice
                .iter()
                .find(|t| t.kind == TokKind::Ident && !is_ident(t, "dyn") && !is_ident(t, "where"))
                .map(|t| t.text.clone());
            return (target, Some(i));
        } else if angle == 0 && is_ident(&tokens[i], "where") {
            let brace = find_next_sym_before(tokens, i + 1, "{", ";");
            let slice = match for_idx {
                Some(fi) => &header[fi + 1..],
                None => &header[..],
            };
            let target = slice
                .iter()
                .find(|t| t.kind == TokKind::Ident && !is_ident(t, "dyn"))
                .map(|t| t.text.clone());
            return (target, brace);
        } else if angle == 0 {
            if is_ident(&tokens[i], "for") {
                for_idx = Some(header.len());
            }
            header.push(&tokens[i]);
        }
        i += 1;
    }
    (None, None)
}

fn parse_ts_js(tokens: &[Token], raw_lines: &[&str]) -> ParsedFile {
    let mut out = ParsedFile::default();
    let mut reexported_names = BTreeSet::new();
    let n = tokens.len();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut classes: Vec<(usize, String)> = Vec::new();

    while i < n {
        let tok = &tokens[i];
        if tok.text == "{" {
            depth += 1;
            i += 1;
            continue;
        }
        if tok.text == "}" {
            while classes.last().is_some_and(|(d, _)| *d >= depth) {
                classes.pop();
            }
            depth = depth.saturating_sub(1);
            i += 1;
            continue;
        }

        // Dynamic import("...") and require("...") anywhere in the file.
        if (is_ident(tok, "require") || is_ident(tok, "import"))
            && i + 3 < n
            && tokens[i + 1].text == "("
            && tokens[i + 2].kind == TokKind::Str
        {
            out.raw_imports.push(RawImport {
                specifier: tokens[i + 2].text.clone(),
                line: tok.line,
                is_mod_decl: false,
            });
            i += 3;
            continue;
        }

        if depth == 0 && is_ident(tok, "import") {
            let line = tok.line;
            if i + 1 < n && tokens[i + 1].kind == TokKind::Str {
                out.raw_imports.push(RawImport {
                    specifier: tokens[i + 1].text.clone(),
                    line,
                    is_mod_decl: false,
                });
                i += 2;
                continue;
            }
            if let Some(fi) = find_ident_before(tokens, i + 1, "from", ";")
                && fi + 1 < n
                && tokens[fi + 1].kind == TokKind::Str
            {
                out.raw_imports.push(RawImport {
                    specifier: tokens[fi + 1].text.clone(),
                    line,
                    is_mod_decl: false,
                });
                i = fi + 2;
                continue;
            }
        }

        if depth == 0
            && is_ident(tok, "export")
            && i + 1 < n
            && (tokens[i + 1].text == "{" || tokens[i + 1].text == "*")
        {
            let line = tok.line;
            let mut cursor = i + 1;
            let mut local_names = Vec::new();
            if tokens[cursor].text == "{" {
                cursor += 1;
                while cursor < n && tokens[cursor].text != "}" {
                    if tokens[cursor].kind == TokKind::Ident {
                        let name = tokens[cursor].text.clone();
                        cursor += 1;
                        if cursor < n && is_ident(&tokens[cursor], "as") {
                            cursor += 2;
                        }
                        local_names.push(name);
                    } else {
                        cursor += 1;
                    }
                }
                if cursor < n && tokens[cursor].text == "}" {
                    cursor += 1;
                }
            } else {
                cursor += 1;
                if cursor < n && is_ident(&tokens[cursor], "as") {
                    cursor += 2;
                }
            }
            if cursor + 1 < n
                && is_ident(&tokens[cursor], "from")
                && tokens[cursor + 1].kind == TokKind::Str
            {
                out.raw_imports.push(RawImport {
                    specifier: tokens[cursor + 1].text.clone(),
                    line,
                    is_mod_decl: false,
                });
                i = cursor + 2;
                continue;
            }
            for name in local_names {
                reexported_names.insert(name);
            }
            i = cursor;
            continue;
        }

        if depth == 0 {
            let mut cursor = i;
            let mut vis = Visibility::Private;
            if is_ident(&tokens[cursor], "export") {
                vis = Visibility::Public;
                cursor += 1;
                if cursor < n && is_ident(&tokens[cursor], "default") {
                    cursor += 1;
                }
            }
            while cursor < n
                && (is_ident(&tokens[cursor], "declare")
                    || is_ident(&tokens[cursor], "async")
                    || is_ident(&tokens[cursor], "abstract"))
            {
                cursor += 1;
            }
            if cursor < n && tokens[cursor].kind == TokKind::Ident {
                let kw = tokens[cursor].text.as_str();
                let kind = match kw {
                    "function" => Some(SymbolKind::Fn),
                    "class" => Some(SymbolKind::Class),
                    "interface" => Some(SymbolKind::Interface),
                    "type" => Some(SymbolKind::Type),
                    "enum" => Some(SymbolKind::Enum),
                    "const" => Some(SymbolKind::Const),
                    "let" | "var" => Some(SymbolKind::Var),
                    _ => None,
                };
                if let Some(mut kind) = kind {
                    let mut name_i = cursor + 1;
                    if kind == SymbolKind::Fn && name_i < n && tokens[name_i].text == "*" {
                        name_i += 1;
                    }
                    if name_i < n && tokens[name_i].kind == TokKind::Ident {
                        let name = tokens[name_i].text.clone();
                        let line = tokens[cursor].line;
                        let is_arrow = matches!(kind, SymbolKind::Const | SymbolKind::Var)
                            && looks_like_ts_function_var(tokens, name_i + 1);
                        if is_arrow {
                            kind = SymbolKind::Fn;
                        }
                        if vis == Visibility::Public
                            || !matches!(kind, SymbolKind::Const | SymbolKind::Var)
                            || is_arrow
                        {
                            out.symbols.push(Symbol {
                                name: name.clone(),
                                kind,
                                visibility: vis,
                                line,
                                signature: extract_signature(raw_lines, line, '{'),
                                parent: None,
                            });
                        }
                        if kind == SymbolKind::Class
                            && let Some(bi) = find_next_sym_before(tokens, name_i + 1, "{", ";")
                        {
                            depth += 1;
                            classes.push((depth, name));
                            i = bi + 1;
                            continue;
                        }
                        i = name_i + 1;
                        continue;
                    }
                }
            }
        } else if let Some((class_depth, class_name)) = classes.last().cloned()
            && depth == class_depth
        {
            let mut cursor = i;
            let mut vis = Visibility::Public;
            while cursor < n
                && matches!(
                    tokens[cursor].text.as_str(),
                    "public"
                        | "private"
                        | "protected"
                        | "static"
                        | "async"
                        | "readonly"
                        | "get"
                        | "set"
                        | "abstract"
                )
            {
                if tokens[cursor].text == "private" || tokens[cursor].text == "protected" {
                    vis = Visibility::Private;
                }
                cursor += 1;
            }
            if cursor + 1 < n && tokens[cursor].kind == TokKind::Ident {
                let name = &tokens[cursor].text;
                let mut after = cursor + 1;
                if after < n && tokens[after].text == "<" {
                    after = skip_balanced(tokens, after, "<", ">");
                }
                if after < n
                    && tokens[after].text == "("
                    && !matches!(
                        name.as_str(),
                        "if" | "for" | "while" | "switch" | "catch" | "return" | "super"
                    )
                {
                    let line = tokens[cursor].line;
                    if name.starts_with('_') {
                        vis = Visibility::Private;
                    }
                    out.symbols.push(Symbol {
                        name: name.clone(),
                        kind: SymbolKind::Method,
                        visibility: vis,
                        line,
                        signature: extract_signature(raw_lines, line, '{'),
                        parent: Some(class_name),
                    });
                    i = after + 1;
                    continue;
                }
            }
        }

        i += 1;
    }

    if !reexported_names.is_empty() {
        for sym in &mut out.symbols {
            if reexported_names.contains(&sym.name) && sym.parent.is_none() {
                sym.visibility = Visibility::Public;
            }
        }
    }

    out
}

fn looks_like_ts_function_var(tokens: &[Token], mut i: usize) -> bool {
    let n = tokens.len();
    let mut paren = 0usize;
    let mut seen_eq = false;
    while i < n && tokens[i].text != ";" {
        if tokens[i].text == "(" {
            paren += 1;
        } else if tokens[i].text == ")" {
            paren = paren.saturating_sub(1);
        } else if tokens[i].text == "=" && paren == 0 {
            seen_eq = true;
            if i + 1 < n
                && (is_ident(&tokens[i + 1], "function") || is_ident(&tokens[i + 1], "async"))
            {
                return true;
            }
        } else if seen_eq && tokens[i].text == "=>" && paren == 0 {
            return true;
        } else if seen_eq && tokens[i].text == "{" && paren == 0 {
            return false;
        }
        i += 1;
    }
    false
}

fn parse_python(tokens: &[Token], raw_lines: &[&str]) -> ParsedFile {
    let mut out = ParsedFile::default();
    let mut lines: Vec<&[Token]> = Vec::new();
    let mut start = 0usize;
    for (idx, tok) in tokens.iter().enumerate() {
        if tok.kind == TokKind::Newline {
            if start < idx {
                lines.push(&tokens[start..idx]);
            }
            start = idx + 1;
        }
    }
    if start < tokens.len() {
        lines.push(&tokens[start..]);
    }

    let mut classes: Vec<(usize, String)> = Vec::new();

    for line_toks in lines {
        let indent = line_toks[0].col;
        let line_no = line_toks[0].line;
        while classes
            .last()
            .is_some_and(|(c_indent, _)| indent <= *c_indent)
        {
            classes.pop();
        }

        if is_ident(&line_toks[0], "import") {
            let mut cursor = 1;
            while cursor < line_toks.len() {
                let mut module = String::new();
                while cursor < line_toks.len()
                    && (line_toks[cursor].kind == TokKind::Ident || line_toks[cursor].text == ".")
                {
                    module.push_str(&line_toks[cursor].text);
                    cursor += 1;
                }
                if !module.is_empty() {
                    out.raw_imports.push(RawImport {
                        specifier: module,
                        line: line_no,
                        is_mod_decl: false,
                    });
                }
                while cursor < line_toks.len() && line_toks[cursor].text != "," {
                    cursor += 1;
                }
                cursor += 1;
            }
            continue;
        }

        if is_ident(&line_toks[0], "from") {
            let mut cursor = 1;
            let mut module = String::new();
            while cursor < line_toks.len() && !is_ident(&line_toks[cursor], "import") {
                module.push_str(&line_toks[cursor].text);
                cursor += 1;
            }
            if !module.is_empty() {
                out.raw_imports.push(RawImport {
                    specifier: module,
                    line: line_no,
                    is_mod_decl: false,
                });
            }
            continue;
        }

        let mut cursor = 0;
        if is_ident(&line_toks[0], "async") && line_toks.len() > 1 {
            cursor = 1;
        }

        if is_ident(&line_toks[cursor], "class")
            && cursor + 1 < line_toks.len()
            && line_toks[cursor + 1].kind == TokKind::Ident
            && indent == 0
        {
            let name = line_toks[cursor + 1].text.clone();
            let vis = py_visibility(&name);
            out.symbols.push(Symbol {
                name: name.clone(),
                kind: SymbolKind::Class,
                visibility: vis,
                line: line_no,
                signature: extract_python_signature(raw_lines, line_no),
                parent: None,
            });
            classes.push((indent, name));
            continue;
        }

        if is_ident(&line_toks[cursor], "def")
            && cursor + 1 < line_toks.len()
            && line_toks[cursor + 1].kind == TokKind::Ident
        {
            let name = line_toks[cursor + 1].text.clone();
            let vis = py_visibility(&name);
            if indent == 0 {
                out.symbols.push(Symbol {
                    name,
                    kind: SymbolKind::Fn,
                    visibility: vis,
                    line: line_no,
                    signature: extract_python_signature(raw_lines, line_no),
                    parent: None,
                });
            } else if let Some((_, class_name)) = classes.last() {
                out.symbols.push(Symbol {
                    name,
                    kind: SymbolKind::Method,
                    visibility: vis,
                    line: line_no,
                    signature: extract_python_signature(raw_lines, line_no),
                    parent: Some(class_name.clone()),
                });
            }
            continue;
        }

        if indent == 0
            && line_toks.len() >= 2
            && line_toks[0].kind == TokKind::Ident
            && (line_toks[1].text == "=" || line_toks[1].text == ":")
            && line_toks[0]
                .text
                .chars()
                .all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit())
            && line_toks[0].text.chars().any(|c| c.is_ascii_uppercase())
        {
            let name = line_toks[0].text.clone();
            out.symbols.push(Symbol {
                visibility: py_visibility(&name),
                name,
                kind: SymbolKind::Const,
                line: line_no,
                signature: extract_signature(raw_lines, line_no, '='),
                parent: None,
            });
        }
    }

    out
}

fn py_visibility(name: &str) -> Visibility {
    if name.starts_with('_') {
        Visibility::Private
    } else {
        Visibility::Public
    }
}

fn parse_go(tokens: &[Token], raw_lines: &[&str]) -> ParsedFile {
    let mut out = ParsedFile::default();
    let n = tokens.len();
    let mut i = 0usize;
    let mut depth = 0usize;

    while i < n {
        let tok = &tokens[i];
        if tok.text == "{" {
            depth += 1;
            i += 1;
            continue;
        }
        if tok.text == "}" {
            depth = depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if depth != 0 {
            i += 1;
            continue;
        }

        if is_ident(tok, "import") {
            if i + 1 < n && tokens[i + 1].text == "(" {
                i += 2;
                while i < n && tokens[i].text != ")" {
                    if tokens[i].kind == TokKind::Str {
                        out.raw_imports.push(RawImport {
                            specifier: tokens[i].text.clone(),
                            line: tokens[i].line,
                            is_mod_decl: false,
                        });
                    }
                    i += 1;
                }
                i += 1;
                continue;
            }
            let mut cursor = i + 1;
            if cursor < n && (tokens[cursor].kind == TokKind::Ident || tokens[cursor].text == ".") {
                cursor += 1;
            }
            if cursor < n && tokens[cursor].kind == TokKind::Str {
                out.raw_imports.push(RawImport {
                    specifier: tokens[cursor].text.clone(),
                    line: tok.line,
                    is_mod_decl: false,
                });
                i = cursor + 1;
                continue;
            }
        }

        if is_ident(tok, "func") {
            let line = tok.line;
            let mut cursor = i + 1;
            let mut parent = None;
            if cursor < n && tokens[cursor].text == "(" {
                let end_p = skip_balanced(tokens, cursor, "(", ")");
                // Extract the receiver type name (last identifier inside the receiver list).
                parent = tokens[cursor + 1..end_p.saturating_sub(1)]
                    .iter()
                    .rev()
                    .find(|t| t.kind == TokKind::Ident)
                    .map(|t| t.text.clone());
                cursor = end_p;
            }
            if cursor < n && tokens[cursor].kind == TokKind::Ident {
                let name = tokens[cursor].text.clone();
                let kind = if parent.is_some() {
                    SymbolKind::Method
                } else {
                    SymbolKind::Fn
                };
                out.symbols.push(Symbol {
                    visibility: go_visibility(&name),
                    name,
                    kind,
                    line,
                    signature: extract_signature(raw_lines, line, '{'),
                    parent,
                });
                i = cursor + 1;
                continue;
            }
        }

        if is_ident(tok, "type") {
            if i + 1 < n && tokens[i + 1].text == "(" {
                let mut cursor = i + 2;
                let mut inner_brace = 0usize;
                let mut last_line = 0usize;
                while cursor < n && (tokens[cursor].text != ")" || inner_brace > 0) {
                    if tokens[cursor].text == "{" {
                        inner_brace += 1;
                    } else if tokens[cursor].text == "}" {
                        inner_brace = inner_brace.saturating_sub(1);
                    } else if inner_brace == 0
                        && tokens[cursor].kind == TokKind::Ident
                        && tokens[cursor].line != last_line
                    {
                        last_line = tokens[cursor].line;
                        let name = tokens[cursor].text.clone();
                        let kind = go_type_kind(tokens.get(cursor + 1));
                        out.symbols.push(Symbol {
                            visibility: go_visibility(&name),
                            name,
                            kind,
                            line: last_line,
                            signature: extract_signature(raw_lines, last_line, '{'),
                            parent: None,
                        });
                    }
                    cursor += 1;
                }
                i = cursor + 1;
                continue;
            } else if i + 1 < n && tokens[i + 1].kind == TokKind::Ident {
                let name = tokens[i + 1].text.clone();
                let line = tok.line;
                let mut after = i + 2;
                if after < n && tokens[after].text == "[" {
                    after = skip_balanced(tokens, after, "[", "]");
                }
                let kind = go_type_kind(tokens.get(after));
                out.symbols.push(Symbol {
                    visibility: go_visibility(&name),
                    name,
                    kind,
                    line,
                    signature: extract_signature(raw_lines, line, '{'),
                    parent: None,
                });
                i += 2;
                continue;
            }
        }

        if (is_ident(tok, "const") || is_ident(tok, "var"))
            && i + 1 < n
            && tokens[i + 1].kind == TokKind::Ident
        {
            let kind = if tok.text == "const" {
                SymbolKind::Const
            } else {
                SymbolKind::Var
            };
            let name = tokens[i + 1].text.clone();
            let line = tok.line;
            out.symbols.push(Symbol {
                visibility: go_visibility(&name),
                name,
                kind,
                line,
                signature: extract_signature(raw_lines, line, '='),
                parent: None,
            });
            i += 2;
            continue;
        }

        i += 1;
    }

    out
}

fn go_type_kind(next: Option<&Token>) -> SymbolKind {
    match next.map(|t| t.text.as_str()) {
        Some("struct") => SymbolKind::Struct,
        Some("interface") => SymbolKind::Interface,
        _ => SymbolKind::Type,
    }
}

fn go_visibility(name: &str) -> Visibility {
    if name.chars().next().is_some_and(char::is_uppercase) {
        Visibility::Public
    } else {
        Visibility::Private
    }
}

fn extract_python_signature(raw_lines: &[&str], line_1based: usize) -> String {
    let Some(first) = raw_lines.get(line_1based.saturating_sub(1)) else {
        return String::new();
    };
    let compact = first.trim().trim_end_matches(':').trim();
    truncate_sig(compact)
}

fn extract_signature(raw_lines: &[&str], line_1based: usize, stop_char: char) -> String {
    let Some(first) = raw_lines.get(line_1based.saturating_sub(1)) else {
        return String::new();
    };
    let trimmed = first.trim();
    let cut = trimmed
        .split_once(stop_char)
        .map(|(head, _)| head.trim())
        .unwrap_or(trimmed);
    let compact = cut.trim_end_matches(';').trim();
    truncate_sig(compact)
}

fn truncate_sig(compact: &str) -> String {
    if compact.chars().count() > 110 {
        let kept: String = compact.chars().take(107).collect();
        format!("{kept}...")
    } else {
        compact.to_string()
    }
}

fn is_ident(tok: &Token, name: &str) -> bool {
    tok.kind == TokKind::Ident && tok.text == name
}

fn is_rust_keyword(name: &str) -> bool {
    matches!(
        name,
        "fn" | "struct"
            | "enum"
            | "trait"
            | "impl"
            | "mod"
            | "use"
            | "pub"
            | "let"
            | "const"
            | "static"
            | "where"
            | "for"
            | "in"
            | "mut"
            | "ref"
            | "self"
            | "Self"
            | "super"
            | "crate"
            | "return"
    )
}

fn skip_balanced(tokens: &[Token], start: usize, open: &str, close: &str) -> usize {
    let mut depth = 0usize;
    let mut i = start;
    while i < tokens.len() {
        if tokens[i].text == open {
            depth += 1;
        } else if tokens[i].text == close {
            depth -= 1;
            if depth == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    tokens.len()
}

fn find_next_sym_before(tokens: &[Token], mut i: usize, target: &str, stop: &str) -> Option<usize> {
    while i < tokens.len() {
        if tokens[i].text == target {
            return Some(i);
        }
        if tokens[i].text == stop {
            return None;
        }
        i += 1;
    }
    None
}

fn find_ident_before(tokens: &[Token], mut i: usize, target: &str, stop: &str) -> Option<usize> {
    while i < tokens.len() {
        if is_ident(&tokens[i], target) {
            return Some(i);
        }
        if tokens[i].text == stop {
            return None;
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rust_ignoring_comments_raw_strings_and_cfg_test() {
        let src = r####"
        // pub fn fake_commented() {}
        /* nested /* pub struct AlsoFake; */ */
        use crate::model::{Symbol, Visibility};
        mod helper;

        pub struct Engine<'a> {
            raw: &'a str,
        }

        impl<'a> Engine<'a> {
            pub fn run(&self) {
                let _s = r#"pub fn inside_raw_string() {}"#;
            }
        }

        #[cfg(test)]
        mod tests {
            pub fn should_be_skipped() {}
        }
        "####;
        let parsed = parse_source(src, Language::Rust);
        let names: Vec<&str> = parsed.symbols.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["Engine", "run"]);
        assert_eq!(parsed.symbols[1].kind, SymbolKind::Method);
        assert_eq!(parsed.symbols[1].parent.as_deref(), Some("Engine"));
        assert!(
            parsed
                .raw_imports
                .iter()
                .any(|r| r.specifier == "crate::model::Symbol")
        );
        assert!(
            parsed
                .raw_imports
                .iter()
                .any(|r| r.specifier == "helper" && r.is_mod_decl)
        );
    }

    #[test]
    fn parses_typescript_exports_and_imports() {
        let src = r#"
        import { read } from './io';
        export interface Config { port: number; }
        export class Server {
            async start() {}
            private stop() {}
        }
        function helper() {}
        export { helper };
        export const build = (x: number) => x + 1;
        "#;
        let parsed = parse_source(src, Language::TypeScript);
        let pub_names: Vec<&str> = parsed
            .symbols
            .iter()
            .filter(|s| s.visibility == Visibility::Public)
            .map(|s| s.name.as_str())
            .collect();
        assert!(pub_names.contains(&"Config"));
        assert!(pub_names.contains(&"Server"));
        assert!(pub_names.contains(&"start"));
        assert!(pub_names.contains(&"helper"));
        assert!(pub_names.contains(&"build"));
        assert!(!pub_names.contains(&"stop"));
        assert_eq!(parsed.raw_imports[0].specifier, "./io");
    }

    #[test]
    fn parses_python_and_go() {
        let py = "from .utils import load\nMAX_RETRIES = 3\nclass Store:\n    '''def fake(): pass'''\n    def get(self): pass\ndef _internal(): pass\n";
        let py_parsed = parse_source(py, Language::Python);
        let py_pub: Vec<&str> = py_parsed
            .symbols
            .iter()
            .filter(|s| s.visibility == Visibility::Public)
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(py_pub, vec!["MAX_RETRIES", "Store", "get"]);
        assert_eq!(py_parsed.raw_imports[0].specifier, ".utils");

        let go = "package main\nimport (\n  \"fmt\"\n  \"example.com/app/internal/db\"\n)\ntype Client struct{}\nfunc (c *Client) Query() {}\nfunc helper() {}\n";
        let go_parsed = parse_source(go, Language::Go);
        let go_pub: Vec<&str> = go_parsed
            .symbols
            .iter()
            .filter(|s| s.visibility == Visibility::Public)
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(go_pub, vec!["Client", "Query"]);
        assert_eq!(go_parsed.raw_imports.len(), 2);
    }
}
