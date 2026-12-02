use tree_sitter::{Language, Node, Parser};

#[derive(Debug, Clone)]
pub struct Sym {
    pub name: String,
    pub qualified: String,
    pub kind: &'static str,
    pub parent: Option<String>,
    pub start_line: usize, // 1-based inclusive
    pub end_line: usize,   // 1-based inclusive
    pub signature: String,
}

/// Every JS/TS file extension `detect_lang` accepts — the one list import
/// resolution (deps.rs) probes against, so the two can't drift.
pub const JS_TS_EXTS: [&str; 8] = [".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".mts", ".cts"];

/// The three language labels the JS/TS grammars index under.
pub fn is_js_ts(lang: &str) -> bool {
    matches!(lang, "javascript" | "typescript" | "tsx")
}

/// Language of an extension-less script, from its `#!` line: `#!/bin/sh`,
/// `#!/usr/bin/env python3`, `#!/usr/bin/env -S node --flag`. `None` for no
/// shebang or an interpreter cona has no grammar for.
pub fn shebang_lang(head: &str) -> Option<&'static str> {
    let line = head.lines().next()?.strip_prefix("#!")?;
    let base = |t: &str| t.rsplit(['/', '\\']).next().unwrap_or(t).to_string();
    let mut toks = line.split_whitespace();
    let mut interp = base(toks.next()?);
    if interp == "env" {
        // skip env's own flags (`-S`, `-i`) and `VAR=value` assignments
        interp = base(toks.find(|t| !t.starts_with('-') && !t.contains('='))?);
    }
    // python3.11 → python, ruby2.7 → ruby
    let name = interp.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    match name {
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "ash" => Some("bash"),
        "python" | "pypy" => Some("python"),
        "node" | "nodejs" | "bun" => Some("javascript"),
        "deno" | "tsx" | "ts-node" => Some("typescript"),
        "ruby" => Some("ruby"),
        "perl" => Some("perl"),
        "lua" | "luajit" => Some("lua"),
        "php" => Some("php"),
        _ => None,
    }
}

/// True when the basename carries no extension — the only files whose
/// language can come from a `#!` line instead of the path.
fn extensionless(path: &str) -> bool {
    let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
    !base.is_empty() && !base.contains('.')
}

/// Whether a path can be code at all, judged without I/O: a known extension,
/// or none (a possible `#!` script). The gate before any read that
/// `detect_src` then settles.
pub fn may_be_code(path: &str) -> bool {
    detect_lang(path).is_some() || extensionless(path)
}

/// `detect_lang`, plus the `#!` line for an extension-less script whose
/// source is already in hand. Pure — prefer it wherever the text was read.
pub fn detect_src(path: &str, src: &str) -> Option<&'static str> {
    detect_lang(path).or_else(|| extensionless(path).then(|| shebang_lang(src)).flatten())
}

/// `detect_lang`, plus the `#!` line read off disk (first 128 bytes, and only
/// for an extension-less path — every other file costs no I/O).
pub fn detect_file(abs: &std::path::Path, rel: &str) -> Option<&'static str> {
    if let Some(l) = detect_lang(rel) {
        return Some(l);
    }
    if !extensionless(rel) {
        return None;
    }
    use std::io::Read;
    let mut head = [0u8; 128];
    let n = std::fs::File::open(abs).ok()?.read(&mut head).ok()?;
    shebang_lang(&String::from_utf8_lossy(&head[..n]))
}

/// Extension-less build files known by their whole basename (`Makefile`,
/// `Dockerfile`). Also lets `Makefile:release` read as a `file:Name` locator.
pub fn named_build_file(base: &str) -> Option<&'static str> {
    match base {
        "Makefile" | "makefile" | "GNUmakefile" => Some("make"),
        "Dockerfile" | "dockerfile" | "Containerfile" => Some("dockerfile"),
        _ => None,
    }
}

pub fn detect_lang(path: &str) -> Option<&'static str> {
    // extension-less build files matched by basename
    let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
    if let Some(lang) = named_build_file(base) {
        return Some(lang);
    }
    match base {
        _ if base.ends_with(".mk") => return Some("make"),
        // Dockerfile.<flavour> / <name>.dockerfile
        _ if base.starts_with("Dockerfile.") || base.ends_with(".dockerfile") => {
            return Some("dockerfile");
        }
        _ => {}
    }
    let ext = path.rsplit('.').next()?;
    match ext {
        "rs" => Some("rust"),
        "py" | "pyi" => Some("python"),
        "js" | "jsx" | "mjs" | "cjs" => Some("javascript"),
        "ts" | "mts" | "cts" => Some("typescript"),
        "tsx" => Some("tsx"),
        "go" => Some("go"),
        "java" => Some("java"),
        "c" | "h" => Some("c"),
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => Some("cpp"),
        "css" => Some("css"),
        "rb" => Some("ruby"),
        "php" => Some("php"),
        "cs" => Some("csharp"),
        "kt" | "kts" => Some("kotlin"),
        "swift" => Some("swift"),
        "sh" | "bash" => Some("bash"),
        "lua" => Some("lua"),
        "scala" | "sc" => Some("scala"),
        "ex" | "exs" => Some("elixir"),
        "dart" => Some("dart"),
        "json" => Some("json"),
        "yaml" | "yml" => Some("yaml"),
        "toml" => Some("toml"),
        "html" | "htm" => Some("html"),
        "md" | "markdown" => Some("markdown"),
        "zig" => Some("zig"),
        "nix" => Some("nix"),
        "hs" => Some("haskell"),
        "ml" | "mli" => Some("ocaml"),
        "svelte" => Some("svelte"),
        // parsed with the CSS grammar (error-tolerant): search only, no symbols
        "scss" | "sass" | "less" => Some("scss"),
        "vue" => Some("vue"),
        // parsed with the HTML grammar (error-tolerant; the `---` frontmatter is
        // text to it): search only, no symbols
        "astro" => Some("astro"),
        "pl" | "pm" => Some("perl"),
        "r" | "R" => Some("r"),
        "jl" => Some("julia"),
        "ps1" | "psm1" | "psd1" => Some("powershell"),
        "m" | "mm" => Some("objc"),
        "xml" | "xsd" | "xsl" | "xslt" | "svg" => Some("xml"),
        "graphql" | "gql" => Some("graphql"),
        "proto" => Some("proto"),
        "sql" => Some("sql"),
        "tf" | "tfvars" | "hcl" => Some("hcl"),
        _ => None,
    }
}

/// Does this language have named code units worth reading one at a time?
///
/// Prose, markup and data (Markdown headings, CSS rules, JSON/YAML keys) are
/// useful `outline`/`grep` targets, but "read one function, not the file" is
/// meaningless for them. The read-advisory hook uses this to stay quiet there.
///
/// Deny-list so a newly added *code* language is advisable by default — the
/// safe direction to be wrong in. Every entry must be reachable from
/// `detect_lang` and have no function-like `classify` kind.
///
/// NOTE: a new prose/markup/data language in `detect_lang` goes here too (see
/// CLAUDE.md "Adding a new language").
pub fn has_callable_symbols(lang: &str) -> bool {
    !matches!(
        lang,
        "markdown" | "json" | "yaml" | "toml" | "css" | "graphql"
            // parse-only code languages: refs/grep work, but NO classify arms,
            // so `show <Symbol>` advice is a dead end
            | "nix" | "svelte" | "vue" | "r" | "scss" | "astro"
    )
}

pub fn language_for(lang: &str) -> Option<Language> {
    match lang {
        "rust" => Some(tree_sitter_rust::LANGUAGE.into()),
        "python" => Some(tree_sitter_python::LANGUAGE.into()),
        "javascript" => Some(tree_sitter_javascript::LANGUAGE.into()),
        "typescript" => Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
        "tsx" => Some(tree_sitter_typescript::LANGUAGE_TSX.into()),
        "go" => Some(tree_sitter_go::LANGUAGE.into()),
        "java" => Some(tree_sitter_java::LANGUAGE.into()),
        "c" => Some(tree_sitter_c::LANGUAGE.into()),
        "cpp" => Some(tree_sitter_cpp::LANGUAGE.into()),
        "css" | "scss" => Some(tree_sitter_css::LANGUAGE.into()),
        "ruby" => Some(tree_sitter_ruby::LANGUAGE.into()),
        "php" => Some(tree_sitter_php::LANGUAGE_PHP.into()),
        "csharp" => Some(tree_sitter_c_sharp::LANGUAGE.into()),
        "kotlin" => Some(tree_sitter_kotlin_ng::LANGUAGE.into()),
        "swift" => Some(tree_sitter_swift::LANGUAGE.into()),
        "bash" => Some(tree_sitter_bash::LANGUAGE.into()),
        "lua" => Some(tree_sitter_lua::LANGUAGE.into()),
        "scala" => Some(tree_sitter_scala::LANGUAGE.into()),
        "elixir" => Some(tree_sitter_elixir::LANGUAGE.into()),
        "dart" => Some(tree_sitter_dart::LANGUAGE.into()),
        "json" => Some(tree_sitter_json::LANGUAGE.into()),
        "yaml" => Some(tree_sitter_yaml::LANGUAGE.into()),
        "toml" => Some(tree_sitter_toml_ng::LANGUAGE.into()),
        "html" | "astro" => Some(tree_sitter_html::LANGUAGE.into()),
        "markdown" => Some(tree_sitter_md::LANGUAGE.into()),
        "zig" => Some(tree_sitter_zig::LANGUAGE.into()),
        "nix" => Some(tree_sitter_nix::LANGUAGE.into()),
        "haskell" => Some(tree_sitter_haskell::LANGUAGE.into()),
        "ocaml" => Some(tree_sitter_ocaml::LANGUAGE_OCAML.into()),
        "svelte" => Some(tree_sitter_svelte_ng::LANGUAGE.into()),
        "perl" => Some(tree_sitter_perl::LANGUAGE.into()),
        "r" => Some(tree_sitter_r::LANGUAGE.into()),
        "julia" => Some(tree_sitter_julia::LANGUAGE.into()),
        "powershell" => Some(tree_sitter_powershell::LANGUAGE.into()),
        "objc" => Some(tree_sitter_objc::LANGUAGE.into()),
        "xml" => Some(tree_sitter_xml::LANGUAGE_XML.into()),
        "graphql" => Some(tree_sitter_graphql::LANGUAGE.into()),
        "proto" => Some(tree_sitter_proto::LANGUAGE.into()),
        "sql" => Some(tree_sitter_sequel::LANGUAGE.into()),
        "hcl" => Some(tree_sitter_hcl::LANGUAGE.into()),
        "make" => Some(tree_sitter_make::LANGUAGE.into()),
        // vue + dockerfile are vendored + compiled in build.rs (their crates pin
        // an incompatible runtime); the ABI-14 TSLanguage works with our 0.26.
        "vue" => Some(unsafe { Language::from_raw(tree_sitter_vue()) }),
        "dockerfile" => Some(unsafe { Language::from_raw(tree_sitter_dockerfile()) }),
        _ => None,
    }
}

// Vendored grammar entry points (see build.rs / vendor/*).
unsafe extern "C" {
    fn tree_sitter_vue() -> *const tree_sitter::ffi::TSLanguage;
    fn tree_sitter_dockerfile() -> *const tree_sitter::ffi::TSLanguage;
}

mod classify;
mod idents;
mod names;
#[cfg(test)]
mod tests;
mod walk;

pub use idents::{
    extract_idents, ident_counts, ident_counts_members, ident_occurrences,
    ident_occurrences_failopen, ident_positions, idents_in_range, ref_lines,
};

/// Declared parameter count from a signature's FIRST `(…)` group — the cheap
/// arity signal for `narrow_by_scope`. Counts top-level commas, ignoring those
/// nested in `<>`/`[]`/`{}` or string/char literals; `()` → 0. `None` without
/// a `(` (e.g. a non-callable), meaning "no arity signal", not "zero params".
///
/// Textual and language-agnostic on purpose: it feeds a single-survivor
/// tiebreak, never a silent pick, so a miscount only leaves a case
/// `·ambiguous` — it can't resolve to the wrong def.
pub fn param_count(sig: &str) -> Option<usize> {
    let bytes = sig.as_bytes();
    let open = bytes.iter().position(|&b| b == b'(')?;
    let mut depth = 0i32; // nesting of () [] {} <>
    let mut in_str: Option<u8> = None; // active quote char
    let mut escaped = false;
    let mut commas = 0usize;
    let mut saw_content = false; // any non-space between the parens
    for &b in &bytes[open..] {
        if let Some(q) = in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                in_str = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => in_str = Some(b),
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    break; // matched the opening paren
                }
            }
            b'<' => depth += 1,
            // only unwind a `<` we opened; comparison operators keep depth ≥1
            b'>' if depth > 1 => depth -= 1,
            b',' if depth == 1 => commas += 1,
            b' ' | b'\t' => {}
            _ if depth >= 1 => saw_content = true,
            _ => {}
        }
    }
    if !saw_content {
        Some(0) // `()` — genuinely zero params
    } else {
        Some(commas + 1)
    }
}

/// Whether the FIRST parameter is an implicit receiver (`self`/`&mut self`,
/// `this`) not written at the call site, so a call passes one arg fewer than
/// `param_count`. Read from the signature because the kind can't tell (Rust
/// methods are kind `fn` too).
pub fn first_param_is_receiver(sig: &str) -> bool {
    let Some(open) = sig.find('(') else {
        return false;
    };
    let rest = &sig[open + 1..];
    // first param = text up to the first top-level comma or the closing paren
    let end = rest.find([',', ')']).unwrap_or(rest.len());
    let first = rest[..end].trim();
    let first = first.trim_start_matches('&');
    let first = first.trim_start_matches("mut ").trim();
    // bare receiver or typed `self: …` / `this: …`
    matches!(first, "self" | "this")
        || first.starts_with("self:")
        || first.starts_with("this:")
        || first.starts_with("self ")
        || first.starts_with("this ")
}

/// One tree-sitter parse of `src` in `lang` — the single entry point every
/// semantic helper goes through.
fn parse(lang: &str, src: &str) -> anyhow::Result<tree_sitter::Tree> {
    let language =
        language_for(lang).ok_or_else(|| anyhow::anyhow!("unsupported language: {lang}"))?;
    let mut parser = Parser::new();
    parser.set_language(&language)?;
    let src = if lang == "swift" {
        blank_swift_directives(src)
    } else {
        std::borrow::Cow::Borrowed(src)
    };
    let tree = parser
        .parse(src.as_ref(), None)
        .ok_or_else(|| anyhow::anyhow!("parse failed"))?;
    if lang == "swift" && tree.root_node().has_error() {
        // Only a broken parse pays for the retry, and it is kept only if it
        // is clean or at least keeps the file's types (root no longer ERROR).
        if let Some(masked) = mask_swift_open_receivers(&src) {
            if let Some(retry) = parser.parse(&masked, None) {
                let r = retry.root_node();
                if !r.has_error() || (tree.root_node().is_error() && !r.is_error()) {
                    return Ok(retry);
                }
            }
        }
    }
    Ok(tree)
}

/// tree-sitter-swift 0.7 reads `open` as the access modifier even where it is
/// a variable: a statement starting `open.x` after another statement in a
/// `case` (`if var open = block { … open.reply?(…) }`) turns the whole file
/// into one ERROR node and drops every type in it. Rename such receivers to
/// `_pen` — same length, so positions and the names read from the ORIGINAL
/// source stay right. `x.open` and `open(` are left alone. None = no change.
fn mask_swift_open_receivers(src: &str) -> Option<String> {
    let b = src.as_bytes();
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    // allocated on the first hit: most `open`s are `open class`/`open func`
    let mut out: Option<Vec<u8>> = None;
    let mut i = 0;
    while let Some(off) = src[i..].find("open") {
        let at = i + off;
        i = at + 4;
        let before_ok = at == 0 || !(ident(b[at - 1]) || b[at - 1] == b'.');
        if before_ok && (b[i..].starts_with(b".") || b[i..].starts_with(b"?.")) {
            out.get_or_insert_with(|| b.to_vec())[at] = b'_';
        }
    }
    out.map(|o| String::from_utf8(o).expect("ASCII-for-ASCII swap"))
}

/// tree-sitter-swift closes a type body at an `#if`/`#endif` inside it, so
/// every member after the block lands at file scope (`ProcessIcon.themeColor`
/// indexed as a free `themeColor`). Blanking the directive lines — same byte
/// length, so every node position still indexes the ORIGINAL source — lets
/// the body parse whole; both branches' declarations stay visible.
fn blank_swift_directives(src: &str) -> std::borrow::Cow<'_, str> {
    let is_directive = |line: &str| {
        let t = line.trim_start();
        ["#if", "#elseif", "#else", "#endif"].iter().any(|d| {
            t.strip_prefix(d)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
        })
    };
    if !src.lines().any(is_directive) {
        return std::borrow::Cow::Borrowed(src);
    }
    let mut out = String::with_capacity(src.len());
    for line in src.split_inclusive('\n') {
        if is_directive(line) {
            // byte-wise, so a multibyte char becomes that many spaces
            out.extend(line.bytes().map(|b| {
                if b == b'\n' || b == b'\r' {
                    b as char
                } else {
                    ' '
                }
            }));
        } else {
            out.push_str(line);
        }
    }
    std::borrow::Cow::Owned(out)
}

/// Kind taxonomy over `classify()` labels. Which kinds are types or callable
/// lives HERE; commands use the predicates instead of hardcoding label lists.
pub const TYPE_KINDS: &[&str] = &[
    "struct",
    "enum",
    "trait",
    "type",
    "class",
    "interface",
    "record",
    "actor",
    "extension",
    "mixin",
];

pub fn is_type_kind(kind: &str) -> bool {
    TYPE_KINDS.contains(&kind)
}

pub fn is_callable_kind(kind: &str) -> bool {
    matches!(kind, "fn" | "fn*" | "def" | "method" | "member")
}

/// Identifier validity for `rename` targets (conservative ASCII rule shared
/// by all bundled grammars).
/// A character of an identifier (Unicode letters/digits + `_`) — the word
/// boundary for textual matching outside tree-sitter.
pub fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

pub fn is_valid_ident(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn extract_symbols(lang: &str, src: &str) -> anyhow::Result<Vec<Sym>> {
    let mut out = Vec::new();
    walk::walk(parse(lang, src)?.root_node(), src, lang, None, &mut out);
    Ok(out)
}

/// Verify that source parses without syntax errors. Returns list of error lines.
pub fn syntax_errors(lang: &str, src: &str) -> anyhow::Result<Vec<usize>> {
    let mut errors = Vec::new();
    collect_errors(parse(lang, src)?.root_node(), &mut errors);
    errors.sort();
    errors.dedup();
    Ok(errors)
}

fn collect_errors(node: Node, out: &mut Vec<usize>) {
    idents::for_each_node(node, |n| {
        if n.is_error() || n.is_missing() {
            out.push(n.start_position().row + 1);
            return false;
        }
        n.has_error() // subtrees without errors are pruned wholesale
    });
}
