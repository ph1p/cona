//! Pure lexical behavior ranking. No stemming, synonyms, type or flow inference;
//! a query word of 3+ chars also matches as a word prefix (`rel` → `relative`)
//! at half weight — agents abbreviate the names they guess.
use std::collections::BTreeSet;

/// Unicode-aware words, including snake_case, camelCase and acronym boundaries.
pub fn tokens(text: &str) -> BTreeSet<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut words = BTreeSet::new();
    let mut word = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let boundary = i > 0
            && c.is_uppercase()
            && (chars[i - 1].is_lowercase()
                || (chars[i - 1].is_uppercase()
                    && chars.get(i + 1).is_some_and(|n| n.is_lowercase())));
        if (boundary || !c.is_alphanumeric()) && !word.is_empty() {
            words.insert(std::mem::take(&mut word));
        }
        if c.is_alphanumeric() {
            word.extend(c.to_lowercase());
        }
    }
    if !word.is_empty() {
        words.insert(word);
    }
    words
}

pub fn query_tokens(query: &str) -> BTreeSet<String> {
    tokens(query)
        .into_iter()
        .filter(|t| {
            !matches!(
                t.as_str(),
                "a" | "an"
                    | "and"
                    | "are"
                    | "as"
                    | "at"
                    | "be"
                    | "by"
                    | "for"
                    | "from"
                    | "how"
                    | "in"
                    | "is"
                    | "it"
                    | "of"
                    | "on"
                    | "or"
                    | "that"
                    | "the"
                    | "this"
                    | "to"
                    | "with"
                    | "where"
                    | "which"
            )
        })
        .take(32)
        .collect()
}

pub struct Fields<'a> {
    pub name: &'a str,
    pub qualified: &'a str,
    pub signature: &'a str,
    pub docs: &'a str,
    pub body: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Match {
    pub score: usize,
    pub reasons: Vec<String>,
}

/// Case-insensitive "contains any query word" test. Every token is a
/// lowercase run of its text, so text this rejects cannot score: callers skip
/// such files, and `score` skips such fields, before building word sets —
/// the scan's main cost on a large repo. One SIMD regex pass, no lowercase copy.
pub struct Needles(Option<regex::Regex>);

impl Needles {
    pub fn new(query: &str, terms: &BTreeSet<String>) -> Self {
        let words = terms
            .iter()
            .map(String::as_str)
            .chain(Some(query.trim()).filter(|q| !q.is_empty()))
            .map(regex::escape)
            .collect::<Vec<_>>();
        if words.is_empty() {
            return Self(None);
        }
        Self(regex::Regex::new(&format!("(?i){}", words.join("|"))).ok())
    }

    /// True when `text` may match; an unbuildable pattern never filters.
    pub fn any(&self, text: &str) -> bool {
        self.0.as_ref().is_none_or(|re| re.is_match(text))
    }
}

/// Per-field presence, not frequency: repeated boilerplate cannot inflate rank.
pub fn score(
    query: &str,
    terms: &BTreeSet<String>,
    needles: &Needles,
    fields: &Fields<'_>,
) -> Option<Match> {
    let exact = !query.trim().is_empty()
        && (query.trim().to_lowercase() == fields.name.to_lowercase()
            || query.trim().to_lowercase() == fields.qualified.to_lowercase());
    if terms.is_empty() && !exact {
        return None;
    }
    let mut score = if exact { 100_000 } else { 0 };
    let mut reasons = if exact {
        vec!["exact name".into()]
    } else {
        vec![]
    };
    let mut covered: BTreeSet<&String> = BTreeSet::new();
    for (label, weight, text) in [
        ("name", 80, fields.name),
        ("signature", 30, fields.signature),
        ("docs", 20, fields.docs),
        ("body", 10, fields.body),
    ] {
        if !needles.any(text) {
            continue;
        }
        let words = tokens(text);
        let matched: Vec<&String> = terms.iter().filter(|t| words.contains(*t)).collect();
        let prefixed: Vec<&String> = terms
            .iter()
            .filter(|t| !words.contains(*t) && is_prefix_of_any(t, &words))
            .collect();
        if !matched.is_empty() || !prefixed.is_empty() {
            score += weight * matched.len() + weight / 2 * prefixed.len();
            covered.extend(matched.iter().chain(&prefixed));
            let shown: Vec<String> = matched
                .iter()
                .map(|t| t.to_string())
                .chain(prefixed.iter().map(|t| format!("{t}…")))
                .collect();
            reasons.push(format!("{label}: {}", shown.join(", ")));
        }
    }
    if score == 0 {
        return None;
    }
    score += covered.len() * 200;
    if !terms.is_empty() && covered.len() == terms.len() {
        score += 500;
    }
    Some(Match { score, reasons })
}

/// Shortest query word that may match as a prefix: `re`/`to` would match
/// half the vocabulary.
const PREFIX_MIN_CHARS: usize = 3;

fn is_prefix_of_any(term: &str, words: &BTreeSet<String>) -> bool {
    term.chars().count() >= PREFIX_MIN_CHARS
        && words
            .range::<str, _>((std::ops::Bound::Excluded(term), std::ops::Bound::Unbounded))
            .next()
            .is_some_and(|w| w.starts_with(term))
}

/// Declaration keywords an agent types around a guessed name
/// (`fn rel_\|func toRel`): they name no behavior and match every body.
const DECL_KEYWORDS: &[&str] = &[
    "async",
    "class",
    "const",
    "def",
    "enum",
    "export",
    "fn",
    "func",
    "function",
    "impl",
    "interface",
    "let",
    "mod",
    "pub",
    "self",
    "static",
    "struct",
    "trait",
    "type",
    "var",
];

/// Name prefixes that say nothing about behavior (`canRebirth`, `getUser`):
/// as a query word they match every `can…`/`get…` symbol in the repo.
const GENERIC_VERBS: &[&str] = &[
    "add", "can", "do", "get", "has", "make", "new", "set", "should", "use",
];

/// The words of a grep pattern that found nothing, as a `score` query: regex
/// syntax, declaration keywords and stopwords dropped, deduped (order is
/// irrelevant to `score`).
/// Empty when nothing name-like remains (`^import`, `"  + `).
pub fn guess_terms(pattern: &str) -> String {
    let mut plain = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            // `\|` is an alternation, `\b`/`\w`/`\s` a class: both separate.
            chars.next();
            plain.push(' ');
        } else {
            plain.push(c);
        }
    }
    query_tokens(&plain)
        .into_iter()
        .filter(|t| {
            t.chars().count() >= 2
                && !t.chars().all(|c| c.is_ascii_digit())
                && !DECL_KEYWORDS.contains(&t.as_str())
                && !GENERIC_VERBS.contains(&t.as_str())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Bound display text by Unicode scalar count without slicing UTF-8 bytes.
pub fn excerpt(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let mut out: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rank(query: &str, name: &str, docs: &str, body: &str) -> usize {
        let terms = query_tokens(query);
        score(
            query,
            &terms,
            &Needles::new(query, &terms),
            &Fields {
                name,
                qualified: name,
                signature: "",
                docs,
                body,
            },
        )
        .map_or(0, |m| m.score)
    }

    #[test]
    fn split_unicode_and_acronyms() {
        assert_eq!(
            tokens("HTTPServer retryDelay café_Δοκιμή"),
            tokens("http server retry delay café δοκιμή")
        );
        assert_eq!(excerpt("é中abc", 2), "é中…");
    }

    #[test]
    fn behavior_and_exact_names() {
        assert!(
            rank("retry timeout", "attempt", "", "retry timeout")
                > rank("retry timeout", "retry", "", "")
        );
        assert!(rank("retry", "retry", "", "") > rank("retry", "worker", "retry", "retry"));
        assert!(
            rank("cache", "cacheResult", "", "") > rank("cache", "worker", "", "cache cache cache")
        );
        assert!(rank("retry", "worker", "retry", "") > rank("retry", "worker", "", "retry"));
    }

    #[test]
    fn stopwords_empty_and_presence_only() {
        assert_eq!(rank("the and", "worker", "", ""), 0);
        assert_eq!(rank("", "worker", "", ""), 0);
        assert_eq!(
            rank("retry", "worker", "", "retry"),
            rank("retry", "worker", "", "retry retry")
        );
        assert_eq!(rank("the", "the", "", ""), 100_000);
        assert_eq!(rank("CAFÉ", "café", "", ""), rank("café", "café", "", ""));
    }

    #[test]
    fn prefix_words_match_at_half_weight() {
        // An abbreviated guess still finds the real name…
        assert!(rank("rel path", "repo_relative", "", "path") > 0);
        // …but a whole word outranks the abbreviation.
        assert!(rank("rel", "rel", "", "") > rank("rel", "relative", "", ""));
        assert!(rank("rel", "rel_path", "", "") > rank("rel", "relative_path", "", ""));
        // Two-letter words never prefix-match.
        assert_eq!(rank("re", "relative", "", ""), 0);
    }

    #[test]
    fn grep_guesses_become_search_terms() {
        assert_eq!(
            guess_terms(r"fn rel_\|fn to_rel\|fn relpath"),
            "rel relpath"
        );
        assert_eq!(
            guess_terms(r"drawCountBadge\|func drawBadge\|countBadge"),
            "badge count draw"
        );
        assert_eq!(guess_terms(r"fn \w*vendor\w*"), "vendor");
        assert_eq!(guess_terms("^import"), "import");
        assert_eq!(guess_terms(r#""  + "#), "");
        assert_eq!(guess_terms("512"), "");
        assert_eq!(guess_terms("canRebirth\\|getUserName"), "name rebirth user");
    }
}
