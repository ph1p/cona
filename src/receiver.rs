//! Receiver-type hints for `refs Type.method` when no site names the type
//! (`inbox.prune()`, `Other().prune()`). Pure and textual: the receiver's type
//! is read from the call line and the file's own declarations
//! (`x: T`, `x = T(…)`, `x = new T(…)`, `T.shared`). It is a hint, not
//! resolution — the caller only DROPS a site when the type is provable AND
//! that type defines its own method of the name; everything else stays,
//! marked ambiguous. Full typing is an LSP's job (CLAUDE.md, Known limits).

use regex::Regex;

/// The type a site's `method` is called on, when the text proves it.
/// `container` = the type enclosing the site (`User` for `User.run`), used for
/// `self.m()`/`this.m()` and for a definition line of `X.method`.
pub fn site_type(
    line: &str,
    method: &str,
    src: &str,
    ln: usize,
    enclosing: &str,
) -> Option<String> {
    let container = enclosing.rsplit_once('.').map(|(c, _)| c);
    let Some(dot) = call_dot(line, method) else {
        // no `.method` on the line: inside `X.method` itself this is its
        // definition (or a bare recursive call) — both belong to X
        return match enclosing.rsplit_once('.') {
            Some((parent, m)) if m == method => Some(last_segment(parent).to_string()),
            _ => None,
        };
    };
    let recv = line[..dot].trim_end_matches(['?', '!']);
    if let Some(open) = recv.strip_suffix(')').and_then(matching_open) {
        // `T(…).m()` / `new T(…).m()`: a constructor call names the type
        let callee = trailing_ident(&recv[..open]);
        return is_type_name(callee).then(|| callee.to_string());
    }
    let ident = trailing_ident(recv);
    if ident.is_empty() {
        return None;
    }
    if ident == "self" || ident == "this" {
        return container.map(|c| last_segment(c).to_string());
    }
    if is_type_name(ident) {
        return Some(ident.to_string()); // `T.m()` — static / type-level call
    }
    declared_type(src, ident, ln)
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

fn last_segment(q: &str) -> &str {
    q.rsplit(['.', ':']).next().unwrap_or(q)
}

/// Types are capitalized in every language this targets (Swift, Kotlin, TS,
/// Java, C#, Rust, Go exported); lowercase receivers are values.
fn is_type_name(s: &str) -> bool {
    s.chars().next().is_some_and(char::is_uppercase)
}

/// The type `ident` is declared with in `src`: the nearest declaration above
/// line `ln` (1-based), else the only one below. Two differing declarations
/// below and none above = unknown.
fn declared_type(src: &str, ident: &str, ln: usize) -> Option<String> {
    let id = regex::escape(ident);
    // `x: T` (Swift/Kotlin/TS/Rust params+props), `x = T(`/`T.`/`T{`/`T::`,
    // `x = new T(` — the type is the first capitalized identifier
    let re = Regex::new(&format!(
        r"(?:^|[^\w.]){id}\s*(?::\s*|=\s*(?:new\s+)?)([A-Z]\w*)\b(?:\s*[(.{{:<?!]|\s*$|\s*[,)=;])"
    ))
    .ok()?;
    let mut above = None;
    let mut below: Vec<String> = Vec::new();
    for (i, line) in src.lines().enumerate() {
        if let Some(c) = re.captures(line) {
            let t = c[1].to_string();
            if i < ln {
                above = Some(t);
            } else if !below.contains(&t) {
                below.push(t);
            }
        }
    }
    above.or_else(|| (below.len() == 1).then(|| below.remove(0)))
}

#[cfg(test)]
mod tests {
    use super::site_type;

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
        site_type(line, "prune", SRC, ln, enclosing)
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
        assert_eq!(site_type("x.pruneAll()", "prune", "", 1, "A.b"), None);
    }
}
