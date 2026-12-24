//! Fuzzy search over the index. Every item here is built the way the vault builds one.

#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use oriel_domain::models::VaultItem;
use oriel_services::{FolderName, Index, ItemSummary, Search};
use serde_json::json;

/// One login summary, from its wire form, so the test uses the real shape.
fn summary(
    id: &str,
    name: &str,
    subtitle: Option<&str>,
    uris: &[&str],
    folder: Option<&str>,
    tags: &[&str],
) -> ItemSummary {
    let uris: Vec<_> = uris.iter().map(|uri| json!({ "uri": uri })).collect();
    let item: VaultItem = serde_json::from_value(json!({
        "schema_version": 1,
        "item_version": 1,
        "created_at": 0,
        "updated_at": 0,
        "name": name,
        "folder_id": folder,
        "tags": tags,
        "data": { "login": { "username": subtitle, "uris": uris } },
    }))
    .unwrap();

    ItemSummary::new(id, &item)
}

fn index(items: Vec<ItemSummary>, folders: Vec<FolderName>) -> Arc<Index> {
    Arc::new(Index {
        items,
        folders,
        damaged: 0,
    })
}

#[test]
fn empty_query_keeps_the_order() {
    let items = vec![
        summary("a", "Alpha", None, &[], None, &[]),
        summary("b", "Beta", None, &[], None, &[]),
        summary("c", "Gamma", None, &[], None, &[]),
    ];
    let mut search = Search::new(index(items, Vec::new()));

    assert_eq!(search.find(""), vec![0, 1, 2]);
    assert_eq!(search.find("   "), vec![0, 1, 2]);
}

#[test]
fn name_beats_subtitle_beats_address() {
    // The same text in three fields, so only the field weight can order them.
    let items = vec![
        summary("name", "acme", None, &[], None, &[]),
        summary("subtitle", "one", Some("acme"), &[], None, &[]),
        summary("address", "two", None, &["acme"], None, &[]),
    ];
    let mut search = Search::new(index(items, Vec::new()));

    assert_eq!(search.find("acme"), vec![0, 1, 2]);
}

#[test]
fn two_words_may_match_different_texts() {
    let items = vec![
        summary("hub", "GitHub", None, &["github.com"], None, &[]),
        summary("lab", "GitLab", None, &["gitlab.com"], None, &[]),
    ];
    let mut search = Search::new(index(items, Vec::new()));

    // "hub" is the name and "com" the address, and only GitHub has both.
    assert_eq!(search.find("hub com"), vec![0]);
    // One word alone is not enough when the query asks for two.
    assert_eq!(search.find("com").len(), 2);
}

#[test]
fn folder_name_and_tag_match() {
    let items = vec![
        summary("a", "Alpha", None, &[], Some("f1"), &[]),
        summary("b", "Beta", None, &[], None, &["travel"]),
        summary("c", "Gamma", None, &[], None, &[]),
    ];
    let folders = vec![FolderName {
        id: "f1".to_owned(),
        name: "Work".to_owned(),
    }];
    let mut search = Search::new(index(items, folders));

    assert_eq!(search.find("work"), vec![0]);
    assert_eq!(search.find("travel"), vec![1]);
}

#[test]
fn accents_are_normalized() {
    let items = vec![
        summary("a", "Müller", None, &[], None, &[]),
        summary("b", "Netflix", None, &[], None, &[]),
    ];
    let mut search = Search::new(index(items, Vec::new()));

    assert_eq!(search.find("Muller"), vec![0]);
    assert_eq!(search.find("müller"), vec![0]);
}

#[test]
fn one_wrong_letter_is_tolerated() {
    let items = vec![
        summary("a", "GitHub", None, &["github.com"], None, &[]),
        summary("b", "Netflix", None, &["netflix.com"], None, &[]),
    ];
    let mut search = Search::new(index(items, Vec::new()));

    assert_eq!(search.find("gihtub"), vec![0]);
    assert_eq!(search.find("netflux"), vec![1]);
}

#[test]
fn nonsense_finds_nothing() {
    let items = vec![
        summary("a", "GitHub", None, &["github.com"], None, &[]),
        summary("b", "Netflix", None, &["netflix.com"], None, &[]),
    ];
    let mut search = Search::new(index(items, Vec::new()));

    assert!(search.find("zzzzqqq").is_empty());
}

#[test]
fn search_is_fast_on_ten_thousand_items() {
    let items = (0..10_000)
        .map(|number| {
            summary(
                &format!("id-{number}"),
                &format!("Service {number}"),
                Some("user@example.com"),
                &[&format!("https://service{number}.example.com")],
                None,
                &[],
            )
        })
        .collect();
    let mut search = Search::new(index(items, Vec::new()));

    let queries: Vec<String> = (0..20).map(|number| format!("service {number}")).collect();
    let mut times = Vec::with_capacity(queries.len());
    for query in &queries {
        let started = Instant::now();
        let found = search.find(query);
        times.push(started.elapsed());
        assert!(!found.is_empty());
    }

    times.sort_unstable();
    let p95 = times[times.len() * 95 / 100];
    // A keystroke has to feel instant; a debug build is far too slow to judge that.
    if cfg!(not(debug_assertions)) {
        assert!(p95 < Duration::from_millis(16), "p95 was {p95:?}");
    }
}

#[test]
fn every_character_stands_for_itself() {
    let items = vec![
        summary("bank", "Bank", None, &[], None, &[]),
        summary("shop", "Shop!", None, &[], None, &[]),
    ];
    let mut search = Search::new(index(items, Vec::new()));

    assert_eq!(search.find("shop!"), vec![1]);
    assert!(search.find("!x").is_empty());
}
