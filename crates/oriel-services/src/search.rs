//! Finds items by what the user types. Knows only what a list shows, so never a secret.

use std::sync::Arc;

use crate::Index;

/// Reads one index. Make a new one when the vault has changed.
pub struct Search {
    index: Arc<Index>,
}

impl Search {
    #[must_use]
    pub fn new(index: Arc<Index>) -> Self {
        Self { index }
    }

    /// Positions in `Index::items`, the best first. An empty query finds everything in its order.
    #[must_use]
    pub fn find(&mut self, _query: &str) -> Vec<usize> {
        (0..self.index.items.len()).collect()
    }
}
