// SPDX-License-Identifier: GPL-3.0-or-later

//! Unsubscribing deletes the show's downloaded files, and a download that
//! finishes after its show is gone leaves no file behind. Feeds and audio
//! come from a local HTTP server.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use beacon_core::DownloadError;
use beacon_core::model::{EpisodeId, ShowId};
use beacon_core::services::clock::SystemClock;
use beacon_core::services::covers::CoverCache;
use beacon_core::services::downloads::{Downloader, Progress};
use beacon_core::services::feeds::FeedClient;
use beacon_core::services::{download_client, http_client, library::Library};
use beacon_core::store::Store;
use httpmock::prelude::*;
use url::Url;

struct Setup {
    library: Library,
    dir: tempfile::TempDir,
    show: ShowId,
    episodes: Vec<EpisodeId>,
}

impl Setup {
    fn downloads(&self) -> PathBuf {
        self.dir.path().join("downloads")
    }

    /// The files in the downloads folder, parts included.
    fn files(&self) -> Vec<PathBuf> {
        match std::fs::read_dir(self.downloads()) {
            Ok(entries) => entries.map(|e| e.unwrap().path()).collect(),
            Err(_) => Vec::new(),
        }
    }
}

async fn subscribed(server: &MockServer) -> Setup {
    let feed = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/plain.xml"),
    )
    .unwrap()
    .replace("{{BASE}}", &server.base_url());
    server
        .mock_async(|when, then| {
            when.method(GET).path("/feed.xml");
            then.status(200).body(feed);
        })
        .await;
    let dir = tempfile::tempdir().unwrap();
    let http = http_client();
    let library = Library::new(
        Store::open_in_memory().unwrap(),
        FeedClient::new(http.clone()),
        CoverCache::new(dir.path().join("covers"), http),
        Downloader::new(dir.path().join("downloads"), download_client()),
        Arc::new(SystemClock),
    );
    let show = library
        .subscribe(&Url::parse(&server.url("/feed.xml")).unwrap())
        .await
        .unwrap();
    let episodes =
        library.with_store(|store| store.episodes(show).unwrap().iter().map(|e| e.id).collect());
    Setup {
        library,
        dir,
        show,
        episodes,
    }
}

async fn serve_audio(server: &MockServer, delay: Duration) {
    server
        .mock_async(|when, then| {
            when.method(GET).path("/audio/sh2.mp3");
            then.status(200)
                .header("content-type", "audio/mpeg")
                .delay(delay)
                .body(vec![7u8; 1000]);
        })
        .await;
}

#[tokio::test]
async fn unsubscribing_deletes_the_shows_downloads() {
    let server = MockServer::start_async().await;
    let setup = subscribed(&server).await;
    serve_audio(&server, Duration::ZERO).await;
    let id = setup.episodes[0];
    let path = setup
        .library
        .download(id, &Progress::default())
        .await
        .unwrap();
    assert!(path.exists());

    // What a download that stopped part way leaves of another episode.
    let other = setup.episodes[1];
    let leftovers = [
        setup.downloads().join(format!("{}.part", other.0)),
        setup.downloads().join(format!("{}.resume", other.0)),
    ];
    for file in &leftovers {
        std::fs::write(file, b"partial").unwrap();
    }

    let removed = setup.library.unsubscribe(setup.show).unwrap();

    assert!(!path.exists(), "the downloaded file is deleted");
    assert_eq!(
        setup.files(),
        Vec::<PathBuf>::new(),
        "and what is left of others"
    );
    let mut removed = removed;
    removed.sort();
    let mut episodes = setup.episodes.clone();
    episodes.sort();
    assert_eq!(removed, episodes, "it names the episodes it removed");
    setup.library.with_store(|store| {
        assert!(store.show(setup.show).unwrap().is_none());
        assert!(store.episode(id).unwrap().is_none());
    });
}

#[tokio::test]
async fn a_download_that_ends_after_its_show_is_gone_leaves_no_file() {
    let server = MockServer::start_async().await;
    let setup = subscribed(&server).await;
    serve_audio(&server, Duration::from_millis(300)).await;
    let id = setup.episodes[0];
    let progress = Progress::default();

    let (result, ()) = tokio::join!(setup.library.download(id, &progress), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        setup.library.unsubscribe(setup.show).unwrap();
    });

    assert!(
        matches!(result, Err(DownloadError::Cancelled)),
        "{result:?}"
    );
    assert_eq!(setup.files(), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn a_show_unsubscribed_during_a_refresh_is_not_a_failure() {
    let server = MockServer::start_async().await;
    let setup = subscribed(&server).await;
    // The feed answers slowly from now on, so the show goes mid-fetch.
    let feed = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/plain-updated.xml"),
    )
    .unwrap()
    .replace("{{BASE}}", &server.base_url());
    server.reset_async().await;
    server
        .mock_async(|when, then| {
            when.method(GET).path("/feed.xml");
            then.status(200)
                .delay(Duration::from_millis(300))
                .body(feed);
        })
        .await;

    let (summary, ()) = tokio::join!(setup.library.refresh_all(), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        setup.library.unsubscribe(setup.show).unwrap();
    });

    let summary = summary.unwrap();
    assert!(summary.failed.is_empty(), "{:?}", summary.failed);
    assert_eq!(summary.added, 0);
}

#[tokio::test]
async fn refreshing_a_show_already_gone_is_not_found() {
    let server = MockServer::start_async().await;
    let setup = subscribed(&server).await;
    setup.library.unsubscribe(setup.show).unwrap();
    assert!(matches!(
        setup.library.refresh(setup.show).await,
        Err(beacon_core::LibraryError::ShowNotFound(_))
    ));
}
