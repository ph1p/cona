//! Pure lexical behavior ranking. No stemming, synonyms, type or flow inference;
//! a query word of 3+ chars also matches as a word prefix (`rel` → `relative`)
//! at half weight — agents abbreviate the names they guess.
use std::collections::{BTreeMap, BTreeSet};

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

/// Query words minus stopwords: English glue, and the declaration keywords an
/// agent types around a guessed name (`fn rel_\|func toRel`) — they name no
/// behavior and match every body.
pub fn query_tokens(query: &str) -> BTreeSet<String> {
    const STOPWORDS: &[&str] = &[
        "a",
        "an",
        "and",
        "are",
        "as",
        "at",
        "async",
        "be",
        "by",
        "class",
        "const",
        "def",
        "enum",
        "export",
        "fn",
        "for",
        "from",
        "func",
        "function",
        "how",
        "impl",
        "in",
        "interface",
        "is",
        "it",
        "let",
        "mod",
        "of",
        "on",
        "or",
        "pub",
        "self",
        "static",
        "struct",
        "that",
        "the",
        "this",
        "to",
        "trait",
        "type",
        "var",
        "where",
        "which",
        "with",
    ];
    tokens(query)
        .into_iter()
        .filter(|t| !STOPWORDS.contains(&t.as_str()))
        .take(32)
        .collect()
}

/// `words` escaped and joined as one regex alternation; empty words dropped.
/// Shared by the search prefilter and grep's `a\|b` literal branches.
pub fn any_of<'a>(words: impl IntoIterator<Item = &'a str>) -> String {
    words
        .into_iter()
        .filter(|w| !w.is_empty())
        .map(regex::escape)
        .collect::<Vec<_>>()
        .join("|")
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
/// such files and symbols, and `score` skips such fields, before building word
/// sets — the scan's main cost on a large repo. One SIMD regex pass, no
/// lowercase copy.
pub struct Needles(Option<regex::Regex>);

impl Needles {
    fn new(query: &str, terms: &BTreeSet<String>) -> Self {
        let alt = any_of(terms.iter().map(String::as_str).chain(Some(query)));
        if alt.is_empty() {
            return Self(None);
        }
        Self(regex::Regex::new(&format!("(?i){alt}")).ok())
    }

    /// True when `text` may match; an unbuildable pattern never filters.
    pub fn any(&self, text: &str) -> bool {
        self.0.as_ref().is_none_or(|re| re.is_match(text))
    }
}

/// A parsed query: built once per scan, shared by every `score` call.
pub struct Query {
    /// Trimmed, lowercased — the exact-name comparand.
    lower: String,
    pub terms: BTreeSet<String>,
    pub needles: Needles,
    /// Percent weight per term (absent = 100), from `with_rarity`.
    rarity: BTreeMap<String, usize>,
    /// One identifier (`configureUartBaud`), not prose: it names a symbol,
    /// so coverage pays by the field a term was found in.
    ident: bool,
}

/// Below this many symbols a word's frequency says little: every term keeps
/// full weight (and small test corpora rank predictably).
const RARITY_MIN_SYMBOLS: usize = 200;

impl Query {
    pub fn new(query: &str) -> Self {
        let query = query.trim();
        let terms = query_tokens(query);
        Self {
            lower: query.to_lowercase(),
            needles: Needles::new(query, &terms),
            terms,
            rarity: BTreeMap::new(),
            ident: !query.is_empty() && !query.contains(char::is_whitespace),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.lower.is_empty()
    }

    /// One identifier, not prose — see `ident`.
    pub fn is_ident(&self) -> bool {
        self.ident
    }

    /// Down-weight terms found in many symbol names (`get`, `can` — which
    /// also prefixes `canvas`): `df(term)` counts the names holding it, out
    /// of `total`. A term in 1 of 500 names or fewer keeps full weight; the
    /// commonest keep 10%.
    pub fn with_rarity(mut self, total: usize, mut df: impl FnMut(&str) -> usize) -> Self {
        if total >= RARITY_MIN_SYMBOLS {
            for term in &self.terms {
                let ratio = total as f64 / df(term).max(1) as f64;
                let pct = (100.0 * ratio.ln() / 500f64.ln()).clamp(10.0, 100.0) as usize;
                if pct < 100 {
                    self.rarity.insert(term.clone(), pct);
                }
            }
        }
        self
    }

    fn weight(&self, term: &str, base: usize) -> usize {
        self.rarity.get(term).map_or(base, |pct| base * pct / 100)
    }

    fn is_exact(&self, name: &str) -> bool {
        name.chars()
            .flat_map(char::to_lowercase)
            .eq(self.lower.chars())
    }
}

/// Per-field presence, not frequency: repeated boilerplate cannot inflate rank.
pub fn score(q: &Query, fields: &Fields<'_>) -> Option<Match> {
    let exact = !q.is_empty() && (q.is_exact(fields.name) || q.is_exact(fields.qualified));
    if q.terms.is_empty() && !exact {
        return None;
    }
    let mut score = if exact { 100_000 } else { 0 };
    let mut reasons = if exact {
        vec!["exact name".into()]
    } else {
        vec![]
    };
    // term → weight of the strongest field that covered it
    let mut covered: BTreeMap<&String, usize> = BTreeMap::new();
    for (label, weight, text) in [
        ("name", 80, fields.name),
        ("signature", 30, fields.signature),
        ("docs", 20, fields.docs),
        ("body", 10, fields.body),
    ] {
        if !q.needles.any(text) {
            continue;
        }
        let words = tokens(text);
        let matched: Vec<&String> = q.terms.iter().filter(|t| words.contains(*t)).collect();
        let prefixed: Vec<&String> = q
            .terms
            .iter()
            .filter(|t| !words.contains(*t) && is_prefix_of_any(t, &words))
            .collect();
        if !matched.is_empty() || !prefixed.is_empty() {
            score += matched.iter().map(|t| q.weight(t, weight)).sum::<usize>()
                + prefixed
                    .iter()
                    .map(|t| q.weight(t, weight / 2))
                    .sum::<usize>();
            for t in matched.iter().chain(&prefixed) {
                let best = covered.entry(*t).or_insert(weight);
                *best = (*best).max(weight);
            }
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
    // Prose ("retry timeout") describes behavior: covering every word in a
    // body is the point. An identifier names a symbol: a long body mentions
    // every word of a guessed name (`configureUartBaud` → a 300-line
    // `__init__`) and must not outrank a symbol NAMED after two of them, so
    // there coverage pays by the field a term was found in.
    let field = |w: usize| if q.ident { w } else { 80 };
    score += covered
        .iter()
        .map(|(t, w)| q.weight(t, 200 * field(*w) / 80))
        .sum::<usize>();
    if !q.terms.is_empty() && covered.len() == q.terms.len() {
        score += 500 * field(covered.values().copied().min().unwrap_or(0)) / 80;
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
        score(
            &Query::new(query),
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
        // an identifier names a symbol: a name match beats a body covering it all
        assert!(
            rank("configureUartBaud", "UART_BAUD", "", "")
                > rank("configureUartBaud", "init", "", "configure uart baud")
        );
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
    fn common_words_weigh_less() {
        let fields = Fields {
            name: "can_draw",
            qualified: "can_draw",
            signature: "",
            docs: "",
            body: "",
        };
        let q = |df: usize| {
            let q = Query::new("can draw").with_rarity(1000, |t| if t == "can" { df } else { 1 });
            score(&q, &fields).unwrap().score
        };
        assert!(q(1) > q(500));
        // Small corpora keep full weight.
        let small = Query::new("can draw").with_rarity(100, |_| 100);
        assert_eq!(score(&small, &fields).unwrap().score, q(1));
        // Declaration keywords are stopwords.
        assert_eq!(query_tokens("fn rel_path"), tokens("rel path"));
    }
}
