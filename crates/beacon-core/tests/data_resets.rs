// SPDX-License-Identifier: GPL-3.0-or-later

//! The Data page's resets that the library does: Fetch All Feeds Again,
//! the covers fetched again after Clear Cache, and every show's filters
//! back to their defaults (Reset Preferences).

use std::path::Path;
use std::sync::Arc;

use beacon_core::model::{DownloadFilter, EpisodeFilter, ShowPrefs, SortOrder};
use beacon_core::services::clock::Clock;
use beacon_core::services::covers::CoverCache;
use beacon_core::services::downloads::Downloader;
use beacon_core::services::feeds::FeedClient;
use beacon_core::services::storage;
use beacon_core::services::{download_client, http_client, library::Library};
use beacon_core::store::Store;
use httpmock::prelude::*;
use jiff::Timestamp;
use url::Url;

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        "2026-10-28T12:00:00Z".parse().unwrap()
    }
}

fn fixture(name: &str, server: &MockServer) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name);
    std::fs::read_to_string(path)
        .unwrap()
        .replace("{{BASE}}", &server.base_url())
}

fn library(cache: &Path) -> Library {
    let http = http_client();
    Library::new(
        Store::open_in_memory().unwrap(),
        FeedClient::new(http.clone()),
        CoverCache::new(cache.join("covers"), http),
        Downloader::new(cache.join("downloads"), download_client()),
        Arc::new(FixedClock),
    )
}

#[tokio::test]
async fn fetching_all_feeds_again_reads_each_one_in_full() {
    let server = MockServer::start_async().await;
    let body = fixture("plain.xml", &server);
    let whole = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/feed.xml")
                .header_missing("if-none-match");
            then.status(200).header("etag", "\"v1\"").body(body);
        })
        .await;
    let unchanged = server
        .mock_async(|when, then| {
            when.method(GET)
                .path("/feed.xml")
                .header("if-none-match", "\"v1\"");
            then.status(304);
        })
        .await;
    let cache = tempfile::tempdir().unwrap();
    let library = library(cache.path());
    let url = Url::parse(&server.url("/feed.xml")).unwrap();
    let id = library.subscribe(&url).await.unwrap();
    // The first refresh stores the tag; the next sends it, and the server
    // says nothing changed.
    library.refresh(id).await.unwrap();
    library.refresh(id).await.unwrap();
    unchanged.assert_calls_async(1).await;
    let before = whole.calls_async().await;

    library
        .with_store(|store| store.forget_feed_validators())
        .unwrap();
    assert_eq!(
        library
            .with_store(|store| store.feed_validators(id))
            .unwrap(),
        Default::default()
    );
    library.refresh(id).await.unwrap();
    assert_eq!(whole.calls_async().await, before + 1, "read in full");
    unchanged.assert_calls_async(1).await;
}

#[tokio::test]
async fn covers_come_back_after_the_cache_is_emptied() {
    let server = MockServer::start_async().await;
    server
        .mock_async(|when, then| {
            when.method(GET).path("/feed.xml");
            then.status(200).body(fixture("seasons.xml", &server));
        })
        .await;
    server
        .mock_async(|when, then| {
            when.method(GET).path("/covers/long-signal.png");
            then.status(200).body(b"\x89PNG fake".as_slice());
        })
        .await;
    let cache = tempfile::tempdir().unwrap();
    let library = library(cache.path());
    let id = library
        .subscribe(&Url::parse(&server.url("/feed.xml")).unwrap())
        .await
        .unwrap();
    let cover = library
        .with_store(|store| store.show(id))
        .unwrap()
        .unwrap()
        .cover_path
        .unwrap();
    assert!(cover.exists());

    storage::empty_dir(&cache.path().join("covers")).unwrap();
    assert!(!cover.exists());
    library.recache_covers().await.unwrap();
    assert_eq!(std::fs::read(&cover).unwrap(), b"\x89PNG fake");
}

#[tokio::test]
async fn resetting_preferences_puts_every_show_back_to_its_defaults() {
    let server = MockServer::start_async().await;
    server
        .mock_async(|when, then| {
            when.method(GET).path("/feed.xml");
            then.status(200).body(fixture("plain.xml", &server));
        })
        .await;
    let cache = tempfile::tempdir().unwrap();
    let library = library(cache.path());
    let id = library
        .subscribe(&Url::parse(&server.url("/feed.xml")).unwrap())
        .await
        .unwrap();
    let defaults = library.with_store(|store| store.show_prefs(id)).unwrap();
    assert_eq!(defaults, ShowPrefs::default());
    let changed = ShowPrefs {
        order: SortOrder::OldestFirst,
        played: EpisodeFilter::Unplayed,
        downloaded: DownloadFilter::Downloaded,
    };
    library
        .with_store(|store| store.set_show_prefs(id, changed))
        .unwrap();

    library
        .with_store(|store| store.reset_show_prefs())
        .unwrap();
    assert_eq!(
        library.with_store(|store| store.show_prefs(id)).unwrap(),
        ShowPrefs::default()
    );
}
