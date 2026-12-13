//! Turning what someone typed into a Tantivy query.
//!
//! The syntax is the web-search style `websearch_to_tsquery` accepted, so
//! the MCP tools' descriptions stay true: words are ANDed, `"quoted
//! phrases"` match in order, `OR` between two words or phrases accepts
//! either, and `-word` excludes. On top of that, the last word can match as
//! a prefix (for search-as-you-type) and words can match with one typo.

use tantivy::Term;
use tantivy::query::{
    BooleanQuery, BoostQuery, FuzzyTermQuery, Occur, PhraseQuery, Query, TermQuery,
};
use tantivy::schema::IndexRecordOption;
use tantivy::tokenizer::TextAnalyzer;

use crate::schema::{Fields, plain_analyzer, stem_analyzer, tokens};

/// One analysed word: its plain (unstemmed) and stemmed forms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub plain: String,
    pub stem: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unit {
    Word(Word),
    Phrase(Vec<Word>),
}

impl Unit {
    pub fn words(&self) -> Vec<&Word> {
        match self {
            Unit::Word(w) => vec![w],
            Unit::Phrase(ws) => ws.iter().collect(),
        }
    }
}

/// A parsed query: every group must match (a group matches when any of its
/// alternatives does), and no excluded unit may.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parsed {
    pub groups: Vec<Vec<Unit>>,
    pub exclude: Vec<Unit>,
    /// The last group's only unit is a word that may still be being typed.
    pub last_is_prefix: bool,
}

impl Parsed {
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    /// Every word that should be highlighted, with whether it may be a prefix.
    pub fn highlight_words(&self) -> Vec<(Word, bool)> {
        let mut out = Vec::new();
        let n = self.groups.len();
        for (gi, g) in self.groups.iter().enumerate() {
            for u in g {
                for w in u.words() {
                    let prefix = self.last_is_prefix && gi + 1 == n;
                    out.push((w.clone(), prefix));
                }
            }
        }
        out
    }
}

#[derive(Debug)]
enum Raw {
    Word { text: String, negated: bool },
    Phrase { text: String, negated: bool },
    Or,
}

fn lex(input: &str) -> Vec<Raw> {
    let mut out = Vec::new();
    let mut chars = input.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let mut negated = false;
        if c == '-' {
            chars.next();
            negated = matches!(chars.peek(), Some(n) if !n.is_whitespace());
            if !negated {
                continue;
            }
        }
        if chars.peek() == Some(&'"') {
            chars.next();
            let mut text = String::new();
            for ch in chars.by_ref() {
                if ch == '"' {
                    break;
                }
                text.push(ch);
            }
            out.push(Raw::Phrase { text, negated });
            continue;
        }
        let mut text = String::new();
        while let Some(&ch) = chars.peek() {
            if ch.is_whitespace() || ch == '"' {
                break;
            }
            text.push(ch);
            chars.next();
        }
        if !negated && text == "OR" {
            out.push(Raw::Or);
        } else if !text.is_empty() {
            out.push(Raw::Word { text, negated });
        }
    }
    out
}

pub struct Analyzers {
    stem: TextAnalyzer,
    plain: TextAnalyzer,
}

impl Default for Analyzers {
    fn default() -> Self {
        Self {
            stem: stem_analyzer(),
            plain: plain_analyzer(),
        }
    }
}

impl Analyzers {
    /// Each token of `text`, plain and stemmed.
    fn words(&mut self, text: &str) -> Vec<Word> {
        tokens(&mut self.plain, text)
            .into_iter()
            .map(|plain| {
                let stem = tokens(&mut self.stem, &plain)
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| plain.clone());
                Word { plain, stem }
            })
            .collect()
    }
}

/// Parses `input`. `prefix` lets the last word match as a prefix, unless the
/// input ends in whitespace or a closing quote (the word is finished).
pub fn parse(input: &str, prefix: bool) -> Parsed {
    let mut an = Analyzers::default();
    let mut parsed = Parsed::default();
    let mut pending_or = false;
    let mut last_was_word = false;
    for raw in lex(input) {
        let (units, negated, is_word) = match raw {
            Raw::Or => {
                pending_or = !parsed.groups.is_empty();
                continue;
            }
            Raw::Word { text, negated } => {
                // "foo-bar" or "v1.2" analyse to several tokens: each must match.
                let units: Vec<Unit> = an.words(&text).into_iter().map(Unit::Word).collect();
                let single = units.len() == 1;
                (units, negated, single)
            }
            Raw::Phrase { text, negated } => {
                let words = an.words(&text);
                let units = match words.len() {
                    0 => Vec::new(),
                    1 => words.into_iter().map(Unit::Word).collect(),
                    _ => vec![Unit::Phrase(words)],
                };
                (units, negated, false)
            }
        };
        if units.is_empty() {
            continue;
        }
        if negated {
            parsed.exclude.extend(units);
            pending_or = false;
            continue;
        }
        let mut units = units.into_iter();
        if pending_or {
            if let (Some(first), Some(group)) = (units.next(), parsed.groups.last_mut()) {
                group.push(first);
            }
            pending_or = false;
        }
        for u in units {
            parsed.groups.push(vec![u]);
        }
        last_was_word = is_word;
    }
    let finished = input.ends_with(|c: char| c.is_whitespace() || c == '"');
    parsed.last_is_prefix = prefix
        && last_was_word
        && !finished
        && parsed
            .groups
            .last()
            .is_some_and(|g| g.len() == 1 && matches!(g[0], Unit::Word(_)));
    parsed
}

fn term_q(field: tantivy::schema::Field, text: &str) -> Box<dyn Query> {
    Box::new(TermQuery::new(
        Term::from_field_text(field, text),
        IndexRecordOption::WithFreqs,
    ))
}

fn boost(q: Box<dyn Query>, by: f32) -> (Occur, Box<dyn Query>) {
    (Occur::Should, Box::new(BoostQuery::new(q, by)))
}

/// How loosely a word may match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Looseness {
    pub prefix: bool,
    pub fuzzy: bool,
}

fn word_query(f: &Fields, w: &Word, loose: Looseness) -> Box<dyn Query> {
    let mut should: Vec<(Occur, Box<dyn Query>)> = vec![
        boost(term_q(f.title, &w.stem), 3.0),
        boost(term_q(f.title_plain, &w.plain), 1.0),
        boost(term_q(f.body, &w.stem), 1.0),
        boost(term_q(f.path, &w.plain), 1.5),
    ];
    if loose.prefix {
        should.push(boost(
            Box::new(FuzzyTermQuery::new_prefix(
                Term::from_field_text(f.title_plain, &w.plain),
                0,
                true,
            )),
            2.0,
        ));
        should.push(boost(
            Box::new(FuzzyTermQuery::new_prefix(
                Term::from_field_text(f.path, &w.plain),
                0,
                true,
            )),
            1.0,
        ));
        if w.stem.chars().count() >= 2 {
            should.push(boost(
                Box::new(FuzzyTermQuery::new_prefix(
                    Term::from_field_text(f.body, &w.stem),
                    0,
                    true,
                )),
                0.5,
            ));
        }
    }
    let len = w.plain.chars().count();
    // Titles and paths are short, so a typo in a three-letter word ("pgs"
    // for "pgx") is still telling there; in bodies it would match noise.
    if loose.fuzzy && len >= 3 {
        for field in [f.title_plain, f.path] {
            should.push(boost(
                Box::new(FuzzyTermQuery::new(
                    Term::from_field_text(field, &w.plain),
                    1,
                    true,
                )),
                1.0,
            ));
        }
    }
    if loose.fuzzy && len >= 4 {
        should.push(boost(
            Box::new(FuzzyTermQuery::new(
                Term::from_field_text(f.body, &w.stem),
                1,
                true,
            )),
            0.3,
        ));
    }
    Box::new(BooleanQuery::new(should))
}

fn phrase_query(f: &Fields, words: &[Word]) -> Box<dyn Query> {
    let terms = |field| -> Vec<Term> {
        words
            .iter()
            .map(|w| Term::from_field_text(field, &w.stem))
            .collect()
    };
    Box::new(BooleanQuery::new(vec![
        boost(Box::new(PhraseQuery::new(terms(f.title))), 3.0),
        boost(Box::new(PhraseQuery::new(terms(f.body))), 1.0),
    ]))
}

fn unit_query(f: &Fields, u: &Unit, loose: Looseness) -> Box<dyn Query> {
    match u {
        Unit::Word(w) => word_query(f, w, loose),
        Unit::Phrase(ws) => phrase_query(f, ws),
    }
}

/// The text part of the query: every group required, exclusions forbidden.
/// `None` when nothing searchable is left (only exclusions, or punctuation).
pub fn text_query(f: &Fields, p: &Parsed, fuzzy: bool) -> Option<Box<dyn Query>> {
    if p.is_empty() {
        return None;
    }
    let n = p.groups.len();
    let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
    for (gi, g) in p.groups.iter().enumerate() {
        let loose = Looseness {
            prefix: p.last_is_prefix && gi + 1 == n,
            fuzzy,
        };
        let q: Box<dyn Query> = if g.len() == 1 {
            unit_query(f, &g[0], loose)
        } else {
            Box::new(BooleanQuery::new(
                g.iter()
                    .map(|u| (Occur::Should, unit_query(f, u, loose)))
                    .collect(),
            ))
        };
        clauses.push((Occur::Must, q));
    }
    let strict = Looseness {
        prefix: false,
        fuzzy: false,
    };
    for u in &p.exclude {
        clauses.push((Occur::MustNot, unit_query(f, u, strict)));
    }
    Some(Box::new(BooleanQuery::new(clauses)))
}

/// A `Must` clause matching any of `values` in `field`.
pub fn any_of(field: tantivy::schema::Field, values: &[String]) -> Box<dyn Query> {
    if values.len() == 1 {
        return term_q(field, &values[0]);
    }
    Box::new(BooleanQuery::new(
        values
            .iter()
            .map(|v| (Occur::Should, term_q(field, v)))
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain_groups(p: &Parsed) -> Vec<Vec<String>> {
        p.groups
            .iter()
            .map(|g| {
                g.iter()
                    .map(|u| match u {
                        Unit::Word(w) => w.plain.clone(),
                        Unit::Phrase(ws) => format!(
                            "\"{}\"",
                            ws.iter()
                                .map(|w| w.plain.as_str())
                                .collect::<Vec<_>>()
                                .join(" ")
                        ),
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn parses_words_phrases_or_and_exclusions() {
        let p = parse(r#"Deploy "release notes" cats OR dogs -draft"#, true);
        assert_eq!(
            plain_groups(&p),
            vec![
                vec!["deploy".to_owned()],
                vec!["\"release notes\"".to_owned()],
                vec!["cats".to_owned(), "dogs".to_owned()],
            ]
        );
        assert_eq!(p.exclude.len(), 1);
        // The last thing typed was an exclusion, which is never a prefix.
        assert!(!p.last_is_prefix);
    }

    #[test]
    fn last_word_is_a_prefix_until_finished() {
        assert!(parse("vesp", true).last_is_prefix);
        assert!(!parse("vesp ", true).last_is_prefix);
        assert!(!parse("vesp", false).last_is_prefix);
        assert!(!parse("\"vesper app\"", true).last_is_prefix);
    }

    #[test]
    fn stems_and_folds() {
        let p = parse("Café Running", false);
        let words: Vec<_> = p.highlight_words().into_iter().map(|(w, _)| w).collect();
        assert_eq!(words[0].plain, "cafe");
        assert_eq!(words[1].plain, "running");
        assert_eq!(words[1].stem, "run");
    }

    #[test]
    fn hyphenated_words_need_every_part() {
        let p = parse("foo-bar", true);
        assert_eq!(
            plain_groups(&p),
            vec![vec!["foo".to_owned()], vec!["bar".to_owned()]]
        );
        assert!(!p.last_is_prefix, "a split word is not one prefix");
    }

    #[test]
    fn nothing_searchable() {
        assert!(parse("-only", true).is_empty());
        assert!(parse("  ... ", true).is_empty());
        assert!(parse("OR", true).is_empty());
    }
}
