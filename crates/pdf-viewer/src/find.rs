//! Searching the document, with the behaviour of pdf.js's `web/pdf_find_controller.js`: search
//! starts at the page in view, wraps around the end, and fills in the match count as it goes.

use std::ops::Range;

use pdf_core::{SearchOptions, SearchText};
use rune::TextEdit;

/// Matches on one page, as ranges of characters.
type Matches = Vec<Range<usize>>;

#[derive(Default)]
pub struct Find {
    pub open: bool,
    /// Matches are marked, and the rest looked for. The bar can be closed meanwhile.
    pub active: bool,
    pub query: TextEdit,
    pub options: SearchOptions,
    pub highlight_all: bool,
    /// By page; `None` for pages not searched yet.
    pages: Vec<Option<Matches>>,
    current: Option<(usize, usize)>,
    seeking: Option<Seek>,
    /// A step landed on a match that has yet to be shown.
    arrived: bool,
    /// Settle on a match without scrolling to it.
    quiet: bool,
    /// The last step went past an end of the document.
    pub wrapped: Option<Wrapped>,
    /// Every page was searched without a match.
    pub not_found: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wrapped {
    Start,
    End,
}

/// A search for the next match, which waits at `page` until it has been searched.
#[derive(Clone, Copy)]
struct Seek {
    page: usize,
    back: bool,
    /// Pages looked at so far.
    seen: usize,
}

/// What a step of [`Find::advance`] did.
pub enum Found {
    /// Searched a page.
    Page,
    /// Settled on a match, which should be scrolled to.
    Match,
    Nothing,
}

impl Find {
    pub fn is_active(&self) -> bool {
        self.active && !self.query.text.is_empty()
    }

    /// Forgets the matches but not the query, for a document whose text changed.
    pub fn clear_results(&mut self) {
        self.pages.clear();
        self.current = None;
        self.seeking = None;
        self.arrived = false;
        self.quiet = false;
        self.wrapped = None;
        self.not_found = false;
    }

    /// Searches afresh from `page`, as when the query changes.
    pub fn restart(&mut self, page: usize) {
        self.clear_results();
        if !self.query.text.is_empty() {
            self.seeking = Some(Seek {
                page,
                back: false,
                seen: 0,
            });
        }
    }

    /// Searches again after the text of the document changed, without going anywhere.
    pub fn refresh(&mut self, page: usize) {
        let page = self.current.map_or(page, |(page, _)| page);
        self.restart(page);
        self.quiet = true;
    }

    /// Whether the current match has yet to be gone to.
    pub fn is_arriving(&self) -> bool {
        self.arrived
    }

    /// Leaves the current match, so that the next step starts from the page in view.
    pub fn let_go(&mut self) {
        self.current = None;
    }

    /// Moves to the next or previous match.
    pub fn step(&mut self, back: bool, page: usize) {
        self.wrapped = None;
        self.not_found = false;
        self.quiet = false;
        let Some((at, index)) = self.current else {
            self.seeking = Some(Seek {
                page,
                back,
                seen: 0,
            });
            return;
        };
        let count = self
            .pages
            .get(at)
            .and_then(Option::as_ref)
            .map_or(0, Vec::len);
        let next = if back {
            index.checked_sub(1)
        } else {
            Some(index + 1)
        };
        match next.filter(|i| *i < count) {
            Some(next) => {
                self.current = Some((at, next));
                self.arrived = true;
            }
            None => {
                self.seeking = Some(Seek {
                    page: at,
                    back,
                    seen: 0,
                });
                self.turn_page();
            }
        }
    }

    fn turn_page(&mut self) {
        let (Some(seek), count) = (&mut self.seeking, self.pages.len().max(1)) else {
            return;
        };
        seek.seen += 1;
        if seek.back {
            if seek.page == 0 {
                self.wrapped = Some(Wrapped::Start);
            }
            seek.page = seek.page.checked_sub(1).unwrap_or(count - 1);
        } else {
            seek.page += 1;
            if seek.page >= count {
                seek.page = 0;
                self.wrapped = Some(Wrapped::End);
            }
        }
    }

    /// Searches one more page, or moves along to a match. `text` gives a page's text once read.
    pub fn advance<'a>(
        &mut self,
        count: usize,
        text: impl Fn(usize) -> Option<&'a SearchText>,
    ) -> Option<Found> {
        if !self.is_active() {
            return None;
        }
        if std::mem::take(&mut self.arrived) {
            return Some(Found::Match);
        }
        self.pages.resize_with(count, || None);

        if let Some(seek) = self.seeking {
            if seek.seen > count {
                self.seeking = None;
                self.wrapped = None;
                self.not_found = true;
                return Some(Found::Nothing);
            }
            if let Some(matches) = &self.pages[seek.page.min(count - 1)] {
                if matches.is_empty() {
                    self.turn_page();
                    return Some(Found::Page);
                }
                let index = if seek.back { matches.len() - 1 } else { 0 };
                self.current = Some((seek.page, index));
                self.seeking = None;
                return Some(if std::mem::take(&mut self.quiet) {
                    Found::Page
                } else {
                    Found::Match
                });
            }
        }
        // The page being waited for comes first, then the rest for the count.
        let first = self.seeking.map_or(0, |s| s.page);
        let page = (0..count)
            .map(|i| (first + i) % count)
            .find(|p| self.pages[*p].is_none() && text(*p).is_some())?;
        self.pages[page] = Some(text(page)?.find(&self.query.text, self.options));
        Some(Found::Page)
    }

    pub fn current_match(&self) -> Option<(usize, Range<usize>)> {
        let (page, index) = self.current?;
        Some((page, self.pages.get(page)?.as_ref()?.get(index)?.clone()))
    }

    /// The matches to mark on a page, with whether each is the current one.
    pub fn shown_on(&self, page: usize) -> impl Iterator<Item = (Range<usize>, bool)> + '_ {
        let matches = self
            .pages
            .get(page)
            .and_then(Option::as_ref)
            .filter(|_| self.is_active());
        matches
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(move |(i, range)| {
                let current = self.current == Some((page, i));
                (current || self.highlight_all).then(|| (range.clone(), current))
            })
    }

    /// The position of the current match among all matches so far, from 1, and their number.
    pub fn count(&self) -> (usize, usize) {
        let on = |page: &Option<Matches>| page.as_ref().map_or(0, Vec::len);
        let total = self.pages.iter().map(on).sum();
        let position = self.current.map_or(0, |(page, index)| {
            self.pages[..page].iter().map(on).sum::<usize>() + index + 1
        });
        (position, total)
    }

    pub fn is_searching(&self) -> bool {
        self.is_active() && (self.pages.is_empty() || self.pages.iter().any(Option::is_none))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finder(query: &str) -> Find {
        let mut find = Find {
            active: true,
            query: TextEdit::new(query),
            ..Find::default()
        };
        find.restart(0);
        find
    }

    fn run(find: &mut Find, pages: &[SearchText]) {
        while find.advance(pages.len(), |p| pages.get(p)).is_some() {}
    }

    fn pages(texts: &[&str]) -> Vec<SearchText> {
        texts.iter().map(|t| SearchText::new(t)).collect()
    }

    #[test]
    fn steps_through_matches_and_wraps() {
        let pages = pages(&["a cat", "none", "cat and cat"]);
        let mut find = finder("cat");
        run(&mut find, &pages);
        assert_eq!((find.current, find.count()), (Some((0, 0)), (1, 3)));
        find.step(false, 0);
        run(&mut find, &pages);
        assert_eq!((find.current, find.count()), (Some((2, 0)), (2, 3)));
        find.step(false, 0);
        find.step(false, 0);
        run(&mut find, &pages);
        assert_eq!(
            (find.current, find.wrapped),
            (Some((0, 0)), Some(Wrapped::End))
        );
        find.step(true, 0);
        run(&mut find, &pages);
        assert_eq!(
            (find.current, find.wrapped),
            (Some((2, 1)), Some(Wrapped::Start))
        );
    }

    #[test]
    fn a_search_starts_at_the_page_in_view() {
        let pages = pages(&["cat", "dog", "cat"]);
        let mut find = finder("cat");
        find.restart(1);
        run(&mut find, &pages);
        assert_eq!((find.current, find.count()), (Some((2, 0)), (2, 2)));
    }

    #[test]
    fn a_missing_phrase_is_reported_once_every_page_is_read() {
        let texts = pages(&["one", "two"]);
        let mut find = finder("cat");
        while find
            .advance(2, |p| texts.get(p).filter(|_| p == 0))
            .is_some()
        {}
        assert!(!find.not_found && find.is_searching());
        run(&mut find, &texts);
        assert!(find.not_found && !find.is_searching());
    }

    #[test]
    fn refreshing_settles_on_a_match_without_going_there() {
        let texts = pages(&["cat", "cat cat"]);
        let mut find = finder("cat");
        run(&mut find, &texts);
        find.step(false, 0);
        run(&mut find, &texts);
        find.refresh(0);
        while let Some(found) = find.advance(2, |p| texts.get(p)) {
            assert!(!matches!(found, Found::Match));
        }
        assert_eq!((find.current, find.count()), (Some((1, 0)), (2, 3)));
    }

    #[test]
    fn only_the_current_match_shows_without_highlight_all() {
        let pages = pages(&["cat cat cat"]);
        let mut find = finder("cat");
        run(&mut find, &pages);
        assert_eq!(find.shown_on(0).collect::<Vec<_>>(), [(0..3, true)]);
        find.highlight_all = true;
        assert_eq!(find.shown_on(0).count(), 3);
    }
}
