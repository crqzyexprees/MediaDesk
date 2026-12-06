//! Search scopes and the paging of Saved websites within one search.

use std::collections::VecDeque;

/// How many Saved websites one page of a search covers.
pub const WEBSITE_PAGE: usize = 16;

/// The set of Sources one search queries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchScope {
    AllSources,
    AllCollections,
    Collection(i64),
}

impl SearchScope {
    /// Reads the scope the shell sends: `all-sources` (the default),
    /// `all-collections`, or a collection ID.
    pub fn from_request(scope: Option<&str>, collection_id: Option<i64>) -> Self {
        match (scope, collection_id) {
            (Some("all-collections"), _) => Self::AllCollections,
            (Some("all-sources"), _) => Self::AllSources,
            (_, Some(id)) => Self::Collection(id),
            _ => Self::AllSources,
        }
    }
}

/// The Saved websites of one search, handed out a page at a time.
pub struct WebsitePages<T> {
    pending: VecDeque<T>,
    total: usize,
}

impl<T> WebsitePages<T> {
    pub fn new(websites: Vec<T>) -> Self {
        Self {
            total: websites.len(),
            pending: websites.into(),
        }
    }

    pub fn next_page(&mut self) -> Vec<T> {
        let count = self.pending.len().min(WEBSITE_PAGE);
        self.pending.drain(..count).collect()
    }

    pub fn total(&self) -> usize {
        self.total
    }

    pub fn remaining(&self) -> usize {
        self.pending.len()
    }

    pub fn searched(&self) -> usize {
        self.total - self.pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_comes_from_the_shell_request() {
        assert_eq!(
            SearchScope::from_request(None, None),
            SearchScope::AllSources
        );
        assert_eq!(
            SearchScope::from_request(Some("all-sources"), None),
            SearchScope::AllSources
        );
        assert_eq!(
            SearchScope::from_request(Some("all-collections"), None),
            SearchScope::AllCollections
        );
        assert_eq!(
            SearchScope::from_request(Some("collection"), Some(4)),
            SearchScope::Collection(4)
        );
        assert_eq!(
            SearchScope::from_request(None, Some(4)),
            SearchScope::Collection(4)
        );
    }

    #[test]
    fn twenty_five_websites_are_searched_in_pages_of_sixteen() {
        let mut pages = WebsitePages::new((1..=25).collect::<Vec<_>>());
        assert_eq!(pages.total(), 25);
        assert_eq!(pages.next_page(), (1..=16).collect::<Vec<_>>());
        assert_eq!((pages.searched(), pages.remaining()), (16, 9));
        assert_eq!(pages.next_page(), (17..=25).collect::<Vec<_>>());
        assert_eq!((pages.searched(), pages.remaining()), (25, 0));
        assert!(pages.next_page().is_empty());
    }

    #[test]
    fn a_small_scope_fits_on_one_page() {
        let mut pages = WebsitePages::new(vec!["a", "b"]);
        assert_eq!(pages.next_page(), ["a", "b"]);
        assert_eq!(pages.remaining(), 0);
    }
}
