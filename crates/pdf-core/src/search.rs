//! Find in page, ported from pdf.js's `web/pdf_find_controller.js` and `web/pdf_find_utils.js`.
//!
//! pdf.js normalises the page text, builds a regular expression from the query, and maps match
//! offsets back. Here each normalised character simply remembers which source characters it came
//! from, which needs no offset arithmetic.

use std::ops::Range;

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SearchOptions {
    pub match_case: bool,
    pub match_diacritics: bool,
    pub entire_word: bool,
}

/// A match, as a range of `char` indices into the page's text.
pub type Match = Range<usize>;

/// Combining marks that change the letter they follow rather than decorate it, so a search must
/// not ignore them (`DIACRITICS_EXCEPTION`).
const SIGNIFICANT_MARKS: [u32; 45] = [
    0x3099, 0x309a, 0x094d, 0x09cd, 0x0a4d, 0x0acd, 0x0b4d, 0x0bcd, 0x0c4d, 0x0ccd, 0x0d3b, 0x0d3c,
    0x0d4d, 0x0dca, 0x0e3a, 0x0eba, 0x0f84, 0x1039, 0x103a, 0x1714, 0x1734, 0x17d2, 0x1a60, 0x1b44,
    0x1baa, 0x1bab, 0x1bf2, 0x1bf3, 0x2d7f, 0xa806, 0xa82c, 0xa8c4, 0xa953, 0xa9c0, 0xaaf6, 0xabed,
    0x0c56, 0x0f71, 0x0f72, 0x0f7a, 0x0f7b, 0x0f7c, 0x0f7d, 0x0f80, 0x0f74,
];

fn is_ignorable_mark(c: char) -> bool {
    is_combining_mark(c) && !SIGNIFICANT_MARKS.contains(&u32::from(c))
}

/// A page's text prepared for searching. Building it is the expensive part, so keep it around.
#[derive(Clone, Debug, Default)]
pub struct SearchText {
    norm: Box<[char]>,
    /// Where the source of a character isn't the one after the source of the character before it:
    /// its index in `norm`, and that of its source.
    jumps: Box<[(u32, u32)]>,
}

impl SearchText {
    pub fn new(text: &str) -> Self {
        Self::build(text, false)
    }

    /// Like [`SearchText::new`], but keeps the hyphen of a word broken across lines, because in
    /// a URL it is part of the address.
    pub(crate) fn keeping_hyphens(text: &str) -> Self {
        Self::build(text, true)
    }

    fn build(text: &str, keep_hyphens: bool) -> Self {
        let source: Vec<char> = text.chars().collect();
        let mut norm = Vec::with_capacity(source.len());
        let mut jumps = Vec::new();
        let mut expected = 0;
        for (i, &c) in source.iter().enumerate() {
            let at = i as u32;
            let mut push = |c: char| {
                if at != expected {
                    jumps.push((norm.len() as u32, at));
                }
                expected = at + 1;
                norm.push(c);
            };
            match c {
                '\n' if joins_without_space(&source, i) => {}
                '\n' => push(' '),
                '-' if !keep_hyphens && breaks_word(&source, i) => {}
                _ => normalize_char(c, &mut push),
            }
        }
        Self {
            norm: norm.into(),
            jumps: jumps.into(),
        }
    }

    pub(crate) fn normalized(&self) -> String {
        self.norm.iter().collect()
    }

    /// The index of the source character that one in `norm` came from.
    fn source(&self, at: usize) -> usize {
        let at = at as u32;
        let passed = self.jumps.partition_point(|(from, _)| *from <= at);
        let (from, source) = match passed.checked_sub(1) {
            Some(last) => self.jumps[last],
            None => (0, 0),
        };
        (source + at - from) as usize
    }

    pub(crate) fn source_range(&self, range: Range<usize>) -> Range<usize> {
        if range.is_empty() || range.end > self.norm.len() {
            return 0..0;
        }
        self.source(range.start)..self.source(range.end - 1) + 1
    }

    /// Every non-overlapping match, in reading order.
    pub fn find(&self, query: &str, options: SearchOptions) -> Vec<Match> {
        let pattern = Pattern::new(query, options);
        let mut matches = Vec::new();
        if pattern.tokens.is_empty() {
            return matches;
        }
        let mut from = 0;
        while from < self.norm.len() {
            let Some(end) = pattern.match_at(&self.norm, from) else {
                from += 1;
                continue;
            };
            if end == from || (options.entire_word && !self.is_entire_word(from, end)) {
                from += 1;
                continue;
            }
            // Spaces that stand for line breaks shouldn't widen the highlight.
            let (mut first, mut last) = (from, end);
            while last > first + 1 && self.norm[last - 1] == ' ' {
                last -= 1;
            }
            while first + 1 < last && self.norm[first] == ' ' {
                first += 1;
            }
            matches.push(self.source_range(first..last));
            from = end;
        }
        matches
    }

    fn is_entire_word(&self, start: usize, end: usize) -> bool {
        self.is_word_break(start) && self.is_word_break(end)
    }

    /// Like Firefox's find, looks only at the two characters around the boundary, so "can" is a
    /// whole word in "can't".
    fn is_word_break(&self, at: usize) -> bool {
        if at == 0 || at >= self.norm.len() {
            return true;
        }
        if is_combining_mark(self.norm[at]) {
            return false;
        }
        let base = self.norm[..at]
            .iter()
            .rposition(|c| !is_combining_mark(*c))
            .unwrap_or(at - 1);
        let before: String = self.norm[base..at].iter().collect();
        let pair = format!("{before}{}", self.norm[at]);
        pair.split_word_bounds()
            .next()
            .is_some_and(|word| word.len() == before.len())
    }
}

/// Whether the hyphen at `i` only marks a word broken across two lines.
fn breaks_word(source: &[char], i: usize) -> bool {
    if source.get(i + 1) != Some(&'\n') {
        return false;
    }
    let before = source[..i].iter().rev().find(|c| !is_combining_mark(**c));
    let (Some(before), Some(after)) = (before, source.get(i + 2)) else {
        return false;
    };
    (before.is_lowercase() && after.is_lowercase())
        || (before.is_uppercase() && after.is_alphabetic())
}

/// Whether the line break at `i` separates nothing: after a hyphen, or between CJK characters.
fn joins_without_space(source: &[char], i: usize) -> bool {
    let Some(&before) = i.checked_sub(1).and_then(|p| source.get(p)) else {
        return false;
    };
    let hyphenated = before == '-' && i >= 2 && !source[i - 2].is_whitespace();
    hyphenated || is_cjk(before)
}

fn is_cjk(c: char) -> bool {
    matches!(u32::from(c),
        0x3005..=0x3007 | 0x3021..=0x3029 | 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF
        | 0xF900..=0xFAFF | 0x20000..=0x3FFFF)
}

/// Decomposes `c`, replacing typographic variants with what people type
/// (`CHARACTERS_TO_NORMALIZE`, then NFKC).
fn normalize_char(c: char, push: &mut impl FnMut(char)) {
    match c {
        '\u{2010}' => push('-'),
        '\u{2018}'..='\u{201B}' => push('\''),
        '\u{201C}'..='\u{201F}' => push('"'),
        '¼' => "1/4".chars().for_each(push),
        '½' => "1/2".chars().for_each(push),
        '¾' => "3/4".chars().for_each(push),
        c if c.is_ascii() => push(c),
        c => std::iter::once(c)
            .nfkd()
            .map(|c| if c.is_whitespace() { ' ' } else { c })
            .for_each(push),
    }
}

enum Token {
    Char(char),
    /// Punctuation, which may have stray spaces around it in the page.
    Punctuation(char),
    /// One or more spaces.
    Spaces,
}

struct Pattern {
    tokens: Vec<Token>,
    match_case: bool,
    match_diacritics: bool,
}

impl Pattern {
    fn new(query: &str, options: SearchOptions) -> Self {
        let mut tokens = Vec::new();
        let mut push = |c: char| {
            if c.is_whitespace() {
                if !matches!(tokens.last(), Some(Token::Spaces)) {
                    tokens.push(Token::Spaces);
                }
            } else if is_ignorable_mark(c) && !options.match_diacritics {
                // Ignored on both sides.
            } else if is_punctuation(c) {
                tokens.push(Token::Punctuation(c));
            } else {
                tokens.push(Token::Char(c));
            }
        };
        for c in query.chars() {
            normalize_char(c, &mut push);
        }
        Self {
            tokens,
            match_case: options.match_case,
            match_diacritics: options.match_diacritics,
        }
    }

    /// Matches the whole pattern starting exactly at `at`, returning the end.
    fn match_at(&self, text: &[char], at: usize) -> Option<usize> {
        let mut i = at;
        for (n, token) in self.tokens.iter().enumerate() {
            match token {
                Token::Spaces => {
                    let end = skip_spaces(text, i);
                    // Punctuation on either side has already allowed for, and may have eaten,
                    // the spaces.
                    let beside_punctuation = n > 0
                        && matches!(self.tokens[n - 1], Token::Punctuation(_))
                        && i > at
                        && text[i - 1] == ' ';
                    if end == i && !beside_punctuation {
                        return None;
                    }
                    i = end;
                }
                Token::Punctuation(c) => {
                    if n > 0 {
                        i = skip_spaces(text, i);
                    }
                    if *text.get(i)? != *c {
                        return None;
                    }
                    i += 1;
                    if n + 1 < self.tokens.len() {
                        i = skip_spaces(text, i);
                    }
                }
                Token::Char(c) => {
                    if !self.same(*text.get(i)?, *c) {
                        return None;
                    }
                    i += 1;
                    if !self.match_diacritics {
                        while text.get(i).is_some_and(|c| is_ignorable_mark(*c)) {
                            i += 1;
                        }
                    } else if !matches!(self.tokens.get(n + 1), Some(Token::Char(c)) if is_combining_mark(*c))
                        && text.get(i).is_some_and(|c| is_ignorable_mark(*c))
                    {
                        // The page has an accent here that the query lacks.
                        return None;
                    }
                }
            }
        }
        Some(i)
    }

    fn same(&self, a: char, b: char) -> bool {
        a == b || (!self.match_case && a.to_lowercase().eq(b.to_lowercase()))
    }
}

fn skip_spaces(text: &[char], mut i: usize) -> usize {
    while text.get(i).is_some_and(|c| *c == ' ') {
        i += 1;
    }
    i
}

fn is_punctuation(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_punctuation();
    }
    matches!(u32::from(c), 0xA1 | 0xA7 | 0xAB | 0xB6 | 0xB7 | 0xBB | 0xBF
        | 0x2010..=0x2027 | 0x2030..=0x205E | 0x3001..=0x3003 | 0x3008..=0x3011 | 0x3014..=0x301F)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(text: &str, query: &str, options: SearchOptions) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        SearchText::new(text)
            .find(query, options)
            .into_iter()
            .map(|m| chars[m].iter().collect())
            .collect()
    }

    fn plain(text: &str, query: &str) -> Vec<String> {
        find(text, query, SearchOptions::default())
    }

    #[test]
    fn ignores_case_unless_asked() {
        assert_eq!(plain("Foo foo FOO", "foo").len(), 3);
        let options = SearchOptions {
            match_case: true,
            ..Default::default()
        };
        assert_eq!(find("Foo foo FOO", "foo", options), ["foo"]);
    }

    #[test]
    fn ignores_diacritics_unless_asked() {
        assert_eq!(plain("résumé resume", "resume"), ["résumé", "resume"]);
        assert_eq!(plain("résumé resume", "résumé"), ["résumé", "resume"]);
        let options = SearchOptions {
            match_diacritics: true,
            ..Default::default()
        };
        assert_eq!(find("résumé resume", "resume", options), ["resume"]);
        assert_eq!(find("résumé resume", "résumé", options), ["résumé"]);
    }

    #[test]
    fn combining_and_precomposed_forms_match_each_other() {
        assert_eq!(
            plain("re\u{301}sume\u{301}", "résumé"),
            ["re\u{301}sume\u{301}"]
        );
    }

    #[test]
    fn entire_word_looks_only_at_neighbours() {
        let options = SearchOptions {
            entire_word: true,
            ..Default::default()
        };
        assert_eq!(find("can cannot can't scan", "can", options).len(), 2);
    }

    #[test]
    fn matches_across_line_breaks() {
        assert_eq!(plain("foo\nbar", "foo bar"), ["foo\nbar"]);
        assert_eq!(
            plain("a hyphen-\nated word", "hyphenated"),
            ["hyphen-\nated"]
        );
        assert_eq!(plain("in 2020-\n2021", "2020-2021"), ["2020-\n2021"]);
        assert_eq!(plain("日本\n語", "日本語"), ["日本\n語"]);
    }

    #[test]
    fn typographic_characters_match_what_people_type() {
        assert_eq!(plain("don’t", "don't"), ["don’t"]);
        assert_eq!(plain("“hi”", "\"hi\""), ["“hi”"]);
        assert_eq!(plain("½ cup", "1/2"), ["½"]);
        assert_eq!(plain("oﬃce", "office"), ["oﬃce"]);
        // A match covering part of a ligature highlights all of it.
        assert_eq!(plain("oﬃce", "off"), ["oﬃ"]);
    }

    #[test]
    fn punctuation_may_have_stray_spaces() {
        assert_eq!(plain("foo , bar", "foo, bar"), ["foo , bar"]);
        assert_eq!(plain("foo,bar", "foo,bar"), ["foo,bar"]);
        assert_eq!(plain("a  b", "a b"), ["a  b"]);
    }

    #[test]
    fn a_line_break_at_the_edge_is_not_highlighted() {
        assert_eq!(plain("foo.\nbar", "foo."), ["foo."]);
    }

    #[test]
    fn empty_queries_match_nothing() {
        assert!(plain("foo", "").is_empty());
        assert!(plain("foo", "  ").is_empty());
    }

    #[test]
    fn hangul_and_significant_marks() {
        assert_eq!(plain("한국어", "한국"), ["한국"]);
        assert_eq!(plain("か\u{3099}", "か").len(), 1);
        assert_eq!(plain("が", "が"), ["が"]);
    }

    #[test]
    fn spaces_around_the_query_count() {
        let text = "trace, traces a\ntrace of data";
        let count = |query: &str| find(text, query, SearchOptions::default()).len();
        assert_eq!(
            (count("trace"), count("trace "), count(" trace")),
            (3, 1, 2)
        );
        assert_eq!(count(" a "), 1);
    }

    #[test]
    fn matches_map_back_through_ligatures_and_joined_lines() {
        let text = "e\u{fb03}cient com-\npute ½ x";
        assert_eq!(
            find(text, "efficient", SearchOptions::default()),
            ["e\u{fb03}cient"]
        );
        assert_eq!(
            find(text, "compute", SearchOptions::default()),
            ["com-\npute"]
        );
        assert_eq!(find(text, "2 x", SearchOptions::default()), ["½ x"]);
    }
}
