//! Receiver-type hints for `refs Type.method` when no site names the type
//! (`inbox.prune()`, `Other().prune()`). Pure and textual: the receiver's type
//! is read from the call line and the file's own declarations
//! (`x: T`, `x = T(…)`, `x = new T(…)`, `T.shared`). It is a hint, not
//! resolution — the caller only DROPS a site when the type is provable AND
//! that type defines its own method of the name; everything else stays,
//! marked ambiguous. Full typing is an LSP's job (CLAUDE.md, Known limits).

use regex::Regex;
use std::collections::HashMap;

/// Site typing over many sites: each file's declarations of a receiver name
/// are scanned once, not once per site (sites arrive grouped by file).
#[derive(Default)]
pub struct Receivers {
    file: String,
    /// receiver name → (1-based line, declared type), in file order
    decls: HashMap<String, Vec<(usize, String)>>,
}

impl Receivers {
    /// The type a site's `method` is called on in `file`, when the text
    /// proves it. `enclosing` = the symbol around the site (`User.run`): its
    /// parent types `self.m()`/`this.m()` and a definition line of `X.method`.
    pub fn site_type(
        &mut self,
        file: &str,
        line: &str,
        method: &str,
        src: &str,
        ln: usize,
        enclosing: &str,
    ) -> Option<String> {
        let ident = match receiver(line, method, enclosing)? {
            Receiver::Type(t) => return Some(t),
            Receiver::Value(ident) => ident,
        };
        if self.file != file {
            self.file = file.to_string();
            self.decls.clear();
        }
        let decls = self
            .decls
            .entry(ident.to_string())
            .or_insert_with(|| declarations(src, ident));
        nearest(decls, ln)
    }
}

enum Receiver<'a> {
    /// the line itself names the type
    Type(String),
    /// a value whose declaration has to be found
    Value(&'a str),
}

fn receiver<'a>(line: &'a str, method: &str, enclosing: &str) -> Option<Receiver<'a>> {
    let (container, member) = match enclosing.rsplit_once('.') {
        Some((c, m)) => (Some(last_segment(c)), m),
        None => (None, ""),
    };
    let Some(dot) = call_dot(line, method) else {
        // no `.method` on the line: inside `X.method` itself this is its
        // definition (or a bare recursive call) — both belong to X
        return container
            .filter(|_| member == method)
            .map(|c| Receiver::Type(c.to_string()));
    };
    let recv = line[..dot].trim_end_matches(['?', '!']);
    if let Some(open) = recv.strip_suffix(')').and_then(matching_open) {
        // `T(…).m()` / `new T(…).m()`: a constructor call names the type
        let callee = trailing_ident(&recv[..open]);
        return is_type_name(callee).then(|| Receiver::Type(callee.to_string()));
    }
    let ident = trailing_ident(recv);
    if ident.is_empty() {
        return None;
    }
    if ident == "self" || ident == "this" {
        return container.map(|c| Receiver::Type(c.to_string()));
    }
    if is_type_name(ident) {
        return Some(Receiver::Type(ident.to_string())); // `T.m()` — static / type-level call
    }
    Some(Receiver::Value(ident))
}

/// Byte offset of the `.` before the first `method` called through a receiver.
fn call_dot(line: &str, method: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = line[from..].find(method) {
        let at = from + i;
        let end = at + method.len();
        let word_end = line[end..].chars().next().is_none_or(|c| !is_ident(c));
        if at > 0 && line.as_bytes()[at - 1] == b'.' && word_end {
            return Some(at - 1);
        }
        from = end;
    }
    None
}

/// Index of the `(` matching the `)` that ended `s` (already stripped).
fn matching_open(s: &str) -> Option<usize> {
    let mut depth = 1usize;
    for (i, c) in s.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The identifier `s` ends with (`self.inbox` → `inbox`).
fn trailing_ident(s: &str) -> &str {
    let s = s.trim_end();
    let start = s
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_ident(*c))
        .last()
        .map_or(s.len(), |(i, _)| i);
    &s[start..]
}

/// `a.b.C` / `a::C` → `C`.
pub(crate) fn last_segment(q: &str) -> &str {
    q.rsplit(['.', ':']).next().unwrap_or(q)
}

/// Types are capitalized in every language this targets (Swift, Kotlin, TS,
/// Java, C#, Rust, Go exported); lowercase receivers are values.
fn is_type_name(s: &str) -> bool {
    s.chars().next().is_some_and(char::is_uppercase)
}

/// Every declaration of `ident` in `src` with its type, as (1-based line, type).
fn declarations(src: &str, ident: &str) -> Vec<(usize, String)> {
    let id = regex::escape(ident);
    // `x: T` (Swift/Kotlin/TS/Rust params+props), `x = T(`/`T.`/`T{`/`T::`,
    // `x = new T(` — the type is the first capitalized identifier
    let Ok(re) = Regex::new(&format!(
        r"(?:^|[^\w.]){id}\s*(?::\s*|=\s*(?:new\s+)?)([A-Z]\w*)\b(?:\s*[(.{{:<?!]|\s*$|\s*[,)=;])"
    )) else {
        return Vec::new();
    };
    src.lines()
        .enumerate()
        .filter(|(_, line)| line.contains(ident))
        .filter_map(|(i, line)| Some((i + 1, re.captures(line)?[1].to_string())))
        .collect()
}

/// The type in force at line `ln`: the nearest declaration above, else the
/// one below when every declaration below agrees (none above = a member
/// declared later in the type). Differing ones below = unknown.
fn nearest(decls: &[(usize, String)], ln: usize) -> Option<String> {
    if let Some((_, t)) = decls.iter().rev().find(|(l, _)| *l <= ln) {
        return Some(t.clone());
    }
    let (_, first) = decls.first()?;
    decls.iter().all(|(_, t)| t == first).then(|| first.clone())
}

#[cfg(test)]
mod tests {
    use super::Receivers;

    const SRC: &str = "\
final class AgentInbox {
    func prune(before: Int) {}
}
struct User {
    let inbox: AgentInbox
    var other = Other()
    func run() {
        inbox.prune(before: 1)
        let o = Other()
        o.prune()
        AgentInbox().prune(before: 2)
        self.inbox.prune(before: 3)
        mystery().prune()
        self.prune()
    }
}";

    fn at(ln: usize, enclosing: &str) -> Option<String> {
        let line = SRC.lines().nth(ln - 1).unwrap();
        Receivers::default().site_type("a.swift", line, "prune", SRC, ln, enclosing)
    }

    #[test]
    fn declared_and_constructed_receivers_name_their_type() {
        assert_eq!(at(8, "User.run").as_deref(), Some("AgentInbox"));
        assert_eq!(at(10, "User.run").as_deref(), Some("Other"));
        assert_eq!(at(11, "User.run").as_deref(), Some("AgentInbox"));
        assert_eq!(at(12, "User.run").as_deref(), Some("AgentInbox"));
    }

    #[test]
    fn self_is_the_container_and_unknowns_stay_unknown() {
        assert_eq!(at(14, "User.run").as_deref(), Some("User"));
        assert_eq!(at(13, "User.run"), None);
    }

    #[test]
    fn a_definition_line_belongs_to_its_parent() {
        assert_eq!(at(2, "AgentInbox.prune").as_deref(), Some("AgentInbox"));
    }

    #[test]
    fn longer_names_are_not_the_method() {
        assert_eq!(
            Receivers::default().site_type("a", "x.pruneAll()", "prune", "", 1, "A.b"),
            None
        );
    }
}
