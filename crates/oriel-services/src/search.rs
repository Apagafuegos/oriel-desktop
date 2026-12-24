//! Finds items by what the user types. Knows only what a list shows, so never a secret.

use std::collections::HashMap;
use std::sync::Arc;

use nucleo::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo::{Config, Matcher, Utf32String};

use crate::{Index, ItemSummary};

/// What a text is worth when it matches. A name is what the user remembers best.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Name,
    Subtitle,
    Other,
}

impl Field {
    /// Name beats subtitle beats address, so the item the user meant comes first.
    const fn weight(self) -> u32 {
        match self {
            Self::Name => 3,
            Self::Subtitle => 2,
            Self::Other => 1,
        }
    }
}

/// The searchable texts of one item, each with the field it came from.
struct Item {
    texts: Vec<Utf32String>,
    fields: Vec<Field>,
}

impl Item {
    /// Name, subtitle, every address, the name of its folder and every tag.
    fn new(item: &ItemSummary, folders: &HashMap<&str, &str>) -> Self {
        let mut texts = Vec::new();
        let mut fields = Vec::new();

        add(&mut texts, &mut fields, &item.name, Field::Name);
        if let Some(subtitle) = &item.subtitle {
            add(&mut texts, &mut fields, subtitle, Field::Subtitle);
        }
        for uri in &item.uris {
            add(&mut texts, &mut fields, &uri.uri, Field::Other);
        }
        if let Some(name) = item.folder_id.as_deref().and_then(|id| folders.get(id)) {
            add(&mut texts, &mut fields, name, Field::Other);
        }
        for tag in &item.tags {
            add(&mut texts, &mut fields, tag, Field::Other);
        }

        Self { texts, fields }
    }
}

/// Keeps the text and its field together, and drops what can never match.
fn add(texts: &mut Vec<Utf32String>, fields: &mut Vec<Field>, text: &str, field: Field) {
    if !text.is_empty() {
        texts.push(Utf32String::from(text));
        fields.push(field);
    }
}

/// One word of the query: its pattern, and the one-typo variants tried last.
struct Word {
    pattern: Pattern,
    typos: Vec<Pattern>,
}

impl Word {
    /// A word of four or more characters is worth retrying with one character removed. A shorter
    /// word has too little left to still mean something.
    fn new(word: &str) -> Self {
        let characters: Vec<char> = word.chars().collect();
        let typos = if characters.len() >= 4 {
            (0..characters.len())
                .map(|skip| {
                    let candidate: String = characters
                        .iter()
                        .enumerate()
                        .filter(|(at, _)| *at != skip)
                        .map(|(_, character)| *character)
                        .collect();
                    parse(&candidate)
                })
                .collect()
        } else {
            Vec::new()
        };

        Self {
            pattern: parse(word),
            typos,
        }
    }

    /// The best text of the item, or one typo away from it when nothing matched and `typos` is on.
    fn score(&self, item: &Item, typos: bool, matcher: &mut Matcher) -> Option<u32> {
        if let Some(score) = best(item, &self.pattern, matcher) {
            return Some(score);
        }
        if !typos {
            return None;
        }

        let mut best_typo: Option<u32> = None;
        for pattern in &self.typos {
            if let Some(score) = best(item, pattern, matcher) {
                // One wrong letter is a weaker reason to show an item, so it ranks below an exact
                // match of the same word.
                let score = score / 4;
                best_typo = Some(best_typo.map_or(score, |current| current.max(score)));
            }
        }
        best_typo
    }
}

/// Case-insensitive, and an accent never hides a match. Every character stands for itself.
fn parse(text: &str) -> Pattern {
    let (case, accents) = (CaseMatching::Ignore, Normalization::Smart);
    Pattern::new(text, case, accents, AtomKind::Fuzzy)
}

/// The best weighted match over every text of the item.
fn best(item: &Item, pattern: &Pattern, matcher: &mut Matcher) -> Option<u32> {
    let mut best: Option<u32> = None;
    for (text, field) in item.texts.iter().zip(&item.fields) {
        if let Some(score) = pattern.score(text.slice(..), matcher) {
            let score = score * field.weight();
            best = Some(best.map_or(score, |current| current.max(score)));
        }
    }
    best
}

/// Scores every item, which needs a match for each word. Positions come along to break ties.
fn collect(
    items: &[Item],
    words: &[Word],
    typos: bool,
    matcher: &mut Matcher,
) -> Vec<(u32, usize)> {
    items
        .iter()
        .enumerate()
        .filter_map(|(position, item)| {
            let mut total = 0u32;
            for word in words {
                total += word.score(item, typos, matcher)?;
            }
            Some((total, position))
        })
        .collect()
}

/// Reads one index. Make a new one when the vault has changed.
pub struct Search {
    index: Arc<Index>,
    items: Vec<Item>,
    matcher: Matcher,
}

impl Search {
    /// Prepares every searchable text once, so a keystroke costs only matching.
    #[must_use]
    pub fn new(index: Arc<Index>) -> Self {
        let folders: HashMap<&str, &str> = index
            .folders
            .iter()
            .map(|folder| (folder.id.as_str(), folder.name.as_str()))
            .collect();
        let items = index
            .items
            .iter()
            .map(|item| Item::new(item, &folders))
            .collect();

        Self {
            index,
            items,
            matcher: Matcher::new(Config::DEFAULT),
        }
    }

    /// Positions in `Index::items`, the best first. An empty query finds everything in its order.
    #[must_use]
    pub fn find(&mut self, query: &str) -> Vec<usize> {
        let words: Vec<Word> = query.split_whitespace().map(Word::new).collect();
        if words.is_empty() {
            return (0..self.index.items.len()).collect();
        }

        let mut scored = collect(&self.items, &words, false, &mut self.matcher);
        if scored.is_empty() {
            // Nothing matched at all, so a single wrong letter is the likely reason.
            scored = collect(&self.items, &words, true, &mut self.matcher);
        }
        scored.sort_by(|left, right| right.0.cmp(&left.0).then(left.1.cmp(&right.1)));

        scored.into_iter().map(|(_, position)| position).collect()
    }
}
