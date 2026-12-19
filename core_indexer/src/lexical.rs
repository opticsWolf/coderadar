//! In-memory BM25 lexical index over a [`ProjectedGraph`].
//!
//! Replaces the old persisted SQLite FTS5 `concepts_fts` table (Phase 3).
//! The index is built on load/update from the live projection: every symbol
//! (functions, classes, modules, imports, constants, type aliases and routes)
//! is a document whose searchable text is its canonical id plus the same
//! entity JSON fields the legacy concept rows carried (name, kind, file_path,
//! signature, docstring, members). No bytes are persisted.
//!
//! Behaviour preserved from the FTS5 path:
//! - escaped (default) queries split on non-alphanumeric runs and apply
//!   implicit AND between terms, so hostile syntax (`cats NOT dogs`,
//!   unbalanced quotes, `*`, `(`) is plain text rather than a syntax error;
//! - `raw = true` accepts the FTS5 expression subset `OR`, `AND`, `NOT`,
//!   parentheses, quoted phrases, and `term*` prefix matches;
//! - results are `(id, rank)` pairs with a negative BM25 rank sorted
//!   ascending (best first), ties broken by id ascending;
//! - `top_k` clamps to `[1, 50]`; an empty query yields no hits.

use std::collections::{HashMap, HashSet};

use crate::types::ProjectedGraph;

const BM25_K1: f64 = 1.2;
const BM25_B: f64 = 0.75;

#[derive(Debug, Clone)]
struct Doc {
    id: String,
    tokens: Vec<String>,
    tf: HashMap<String, usize>,
}

impl Doc {
    fn len(&self) -> usize {
        self.tokens.len()
    }
}

/// An immutable BM25 index built from one projection snapshot.
#[derive(Debug, Clone)]
pub struct LexicalIndex {
    docs: Vec<Doc>,
    df: HashMap<String, usize>,
    avgdl: f64,
}

impl LexicalIndex {
    /// Build the index from every entity the projection holds.
    pub fn build(snap: &ProjectedGraph) -> Self {
        let mut texts: Vec<(String, String)> = Vec::new();
        let mut push = |id: &String| {
            if let Some(row) = crate::api::entity_json(snap, id) {
                let body = serde_json::to_string(&row).unwrap_or_default();
                texts.push((id.clone(), format!("{id} {body}")));
            }
        };
        for id in snap.functions.keys() {
            push(id);
        }
        for id in snap.classes.keys() {
            push(id);
        }
        for id in snap.modules.keys() {
            push(id);
        }
        for id in snap.imports.keys() {
            push(id);
        }
        for id in snap.constants.keys() {
            push(id);
        }
        for id in snap.type_aliases.keys() {
            push(id);
        }
        for id in snap.routes.keys() {
            push(id);
        }
        texts.sort_by(|a, b| a.0.cmp(&b.0));
        let mut df: HashMap<String, usize> = HashMap::new();
        let mut docs = Vec::with_capacity(texts.len());
        let mut total_len = 0usize;
        for (id, text) in texts {
            let tokens = tokenize(&text);
            let mut tf: HashMap<String, usize> = HashMap::new();
            for token in &tokens {
                *tf.entry(token.clone()).or_insert(0) += 1;
            }
            for token in tf.keys() {
                *df.entry(token.clone()).or_insert(0) += 1;
            }
            total_len += tokens.len();
            docs.push(Doc { id, tokens, tf });
        }
        let avgdl = if docs.is_empty() {
            0.0
        } else {
            total_len as f64 / docs.len() as f64
        };
        Self { docs, df, avgdl }
    }

    /// Number of indexed documents (diagnostics/tests).
    pub fn len(&self) -> usize {
        self.docs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }

    /// Search the index, returning `(id, negative_bm25_rank)` best-first.
    pub fn search(&self, query: &str, top_k: usize, raw: bool) -> Vec<(String, f64)> {
        let top_k = top_k.clamp(1, 50);
        if self.docs.is_empty() || query.trim().is_empty() {
            return Vec::new();
        }
        let parsed = if raw {
            match parse_raw(query) {
                Some(expr) => expr,
                None => return Vec::new(),
            }
        } else {
            let terms = tokenize(query);
            if terms.is_empty() {
                return Vec::new();
            }
            let mut unique = Vec::new();
            let mut seen = HashSet::new();
            for term in terms {
                if seen.insert(term.clone()) {
                    unique.push(term);
                }
            }
            QueryExpr::And(
                unique
                    .into_iter()
                    .map(|term| QueryTerm {
                        tokens: vec![term],
                        prefix: false,
                    })
                    .map(QueryExpr::Term)
                    .collect(),
            )
        };
        let positive = parsed.positive_terms();
        let mut scored: Vec<(String, f64)> = Vec::new();
        for doc in &self.docs {
            if !parsed.matches(doc) {
                continue;
            }
            let score = self.bm25(doc, &positive);
            scored.push((doc.id.clone(), -score));
        }
        scored.sort_by(|a, b| {
            a.1.partial_cmp(&b.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        scored.truncate(top_k);
        scored
    }

    fn bm25(&self, doc: &Doc, terms: &[QueryTerm]) -> f64 {
        let n = self.docs.len() as f64;
        let dl = doc.len() as f64;
        let mut score = 0.0;
        for term in terms {
            let tf = if term.prefix {
                doc.tf
                    .iter()
                    .filter(|(token, _)| token.starts_with(&term.tokens[0]))
                    .map(|(_, count)| *count)
                    .sum::<usize>() as f64
            } else {
                doc.tf.get(&term.tokens[0]).copied().unwrap_or(0) as f64
            };
            if tf == 0.0 {
                continue;
            }
            let df = if term.prefix {
                self.df
                    .iter()
                    .filter(|(token, _)| token.starts_with(&term.tokens[0]))
                    .map(|(_, count)| *count)
                    .sum::<usize>() as f64
            } else {
                self.df.get(&term.tokens[0]).copied().unwrap_or(0) as f64
            };
            if df == 0.0 {
                continue;
            }
            let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln().max(0.0);
            let norm = if self.avgdl > 0.0 {
                dl / self.avgdl
            } else {
                0.0
            };
            let denom = tf + BM25_K1 * (1.0 - BM25_B + BM25_B * norm);
            score += idf * (tf * (BM25_K1 + 1.0)) / denom;
        }
        score
    }
}

#[derive(Debug, Clone)]
struct QueryTerm {
    tokens: Vec<String>,
    prefix: bool,
}

impl QueryTerm {
    fn matches(&self, doc: &Doc) -> bool {
        if self.tokens.is_empty() {
            return false;
        }
        if self.prefix {
            return doc
                .tokens
                .iter()
                .any(|token| token.starts_with(&self.tokens[0]));
        }
        if self.tokens.len() == 1 {
            return doc.tf.contains_key(&self.tokens[0]);
        }
        doc.tokens
            .windows(self.tokens.len())
            .any(|window| window == self.tokens.as_slice())
    }
}

#[derive(Debug, Clone)]
enum QueryExpr {
    Term(QueryTerm),
    Not(Box<QueryExpr>),
    And(Vec<QueryExpr>),
    Or(Vec<QueryExpr>),
}

impl QueryExpr {
    fn matches(&self, doc: &Doc) -> bool {
        match self {
            QueryExpr::Term(term) => term.matches(doc),
            QueryExpr::Not(inner) => !inner.matches(doc),
            QueryExpr::And(items) => items.iter().all(|item| item.matches(doc)),
            QueryExpr::Or(items) => items.iter().any(|item| item.matches(doc)),
        }
    }

    fn positive_terms(&self) -> Vec<QueryTerm> {
        let mut out = Vec::new();
        self.collect_positive(&mut out, false);
        out
    }

    fn collect_positive(&self, out: &mut Vec<QueryTerm>, negated: bool) {
        match self {
            QueryExpr::Term(term) => {
                if !negated {
                    out.push(term.clone());
                }
            }
            QueryExpr::Not(inner) => inner.collect_positive(out, !negated),
            QueryExpr::And(items) | QueryExpr::Or(items) => {
                for item in items {
                    item.collect_positive(out, negated);
                }
            }
        }
    }
}

/// FTS5 unicode61-like tokenizer: split on non-alphanumeric and lowercase.
pub fn tokenize(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_lowercase)
        .collect()
}

// ── Raw FTS5 expression subset parser ─────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
enum RawToken {
    Word(String),
    Phrase(String),
    And,
    Or,
    Not,
    LParen,
    RParen,
}

fn lex_raw(input: &str) -> Option<Vec<RawToken>> {
    let mut chars = input.chars().peekable();
    let mut out = Vec::new();
    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        match ch {
            '(' => {
                chars.next();
                out.push(RawToken::LParen);
            }
            ')' => {
                chars.next();
                out.push(RawToken::RParen);
            }
            '"' => {
                chars.next();
                let mut phrase = String::new();
                let mut closed = false;
                while let Some(c) = chars.next() {
                    if c == '"' {
                        if chars.peek() == Some(&'"') {
                            chars.next();
                            phrase.push('"');
                        } else {
                            closed = true;
                            break;
                        }
                    } else {
                        phrase.push(c);
                    }
                }
                if !closed {
                    return None;
                }
                out.push(RawToken::Phrase(phrase));
            }
            _ => {
                let mut word = String::new();
                while let Some(&c) = chars.peek() {
                    if c.is_whitespace() || c == '(' || c == ')' || c == '"' {
                        break;
                    }
                    word.push(c);
                    chars.next();
                }
                let token = match word.as_str() {
                    "AND" => RawToken::And,
                    "OR" => RawToken::Or,
                    "NOT" => RawToken::Not,
                    _ => RawToken::Word(word),
                };
                out.push(token);
            }
        }
    }
    Some(out)
}

fn parse_raw(input: &str) -> Option<QueryExpr> {
    let tokens = lex_raw(input)?;
    if tokens.is_empty() {
        return None;
    }
    let mut parser = RawParser { tokens, pos: 0 };
    let expr = parser.parse_or()?;
    if parser.pos != parser.tokens.len() {
        return None;
    }
    Some(expr)
}

struct RawParser {
    tokens: Vec<RawToken>,
    pos: usize,
}

impl RawParser {
    fn peek(&self) -> Option<&RawToken> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<RawToken> {
        let token = self.tokens.get(self.pos).cloned();
        if token.is_some() {
            self.pos += 1;
        }
        token
    }

    fn parse_or(&mut self) -> Option<QueryExpr> {
        let mut items = vec![self.parse_and()?];
        while matches!(self.peek(), Some(RawToken::Or)) {
            self.pos += 1;
            items.push(self.parse_and()?);
        }
        if items.len() == 1 {
            Some(items.remove(0))
        } else {
            Some(QueryExpr::Or(items))
        }
    }

    fn parse_and(&mut self) -> Option<QueryExpr> {
        let mut items = vec![self.parse_not()?];
        loop {
            match self.peek() {
                Some(RawToken::And) => {
                    self.pos += 1;
                    items.push(self.parse_not()?);
                }
                Some(RawToken::RParen) | None => break,
                Some(RawToken::Or) => break,
                _ => items.push(self.parse_not()?),
            }
        }
        if items.len() == 1 {
            Some(items.remove(0))
        } else {
            Some(QueryExpr::And(items))
        }
    }

    fn parse_not(&mut self) -> Option<QueryExpr> {
        if matches!(self.peek(), Some(RawToken::Not)) {
            self.pos += 1;
            return Some(QueryExpr::Not(Box::new(self.parse_not()?)));
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Option<QueryExpr> {
        match self.next()? {
            RawToken::LParen => {
                let inner = self.parse_or()?;
                if !matches!(self.next(), Some(RawToken::RParen)) {
                    return None;
                }
                Some(inner)
            }
            RawToken::Phrase(text) => {
                let tokens = tokenize(&text);
                if tokens.is_empty() {
                    return None;
                }
                Some(QueryExpr::Term(QueryTerm {
                    tokens,
                    prefix: false,
                }))
            }
            RawToken::Word(word) => {
                // Column filters are ignored as plain text prefixes; a bare
                // `*` becomes no term.
                let word = word
                    .rsplit_once(':')
                    .map(|(_, tail)| tail)
                    .unwrap_or(&word)
                    .to_string();
                let prefix = word.ends_with('*');
                let cleaned = word.trim_end_matches('*');
                let tokens = tokenize(cleaned);
                if tokens.is_empty() {
                    return None;
                }
                Some(QueryExpr::Term(QueryTerm {
                    tokens: if prefix {
                        tokens.into_iter().take(1).collect()
                    } else {
                        tokens
                    },
                    prefix,
                }))
            }
            RawToken::And | RawToken::Or | RawToken::Not | RawToken::RParen => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::CodeGraph;
    use crate::graph::GraphConfig;

    fn fixture() -> ProjectedGraph {
        let graph = CodeGraph::new(GraphConfig::default());
        let source = "def start_watcher(path):\n    \"\"\"Debounce the file watcher.\"\"\"\n    return path\n\ndef authenticate(token):\n    \"\"\"Check the service token.\"\"\"\n    return token\n";
        graph
            .index_file(source, "svc.py", &crate::types::Language::Python)
            .expect("index");
        (*graph.snapshot()).clone()
    }

    #[test]
    fn tokenizer_splits_like_fts5() {
        assert_eq!(
            tokenize("export_snapshot Foo-Bar"),
            vec!["export", "snapshot", "foo", "bar"]
        );
    }

    #[test]
    fn escaped_query_is_and_and_raw_is_or() {
        let idx = LexicalIndex::build(&fixture());
        assert!(idx.search("watcher token", 10, false).is_empty());
        let raw = idx.search("watcher OR token", 10, true);
        let ids: Vec<&str> = raw.iter().map(|(id, _)| id.as_str()).collect();
        assert!(ids.contains(&"svc.py::start_watcher"), "{ids:?}");
        assert!(ids.contains(&"svc.py::authenticate"), "{ids:?}");
    }

    #[test]
    fn ranks_are_negative_ascending_and_tie_broken_by_id() {
        let idx = LexicalIndex::build(&fixture());
        let hits = idx.search("watcher", 10, false);
        assert!(!hits.is_empty());
        for pair in hits.windows(2) {
            assert!(pair[0].1 <= pair[1].1);
            if pair[0].1 == pair[1].1 {
                assert!(pair[0].0 <= pair[1].0);
            }
        }
        assert!(hits[0].1 < 0.0);
    }
}
