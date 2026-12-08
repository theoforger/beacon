// SPDX-License-Identifier: GPL-3.0-or-later

//! Subscribing and refreshing: fetch a feed, then store what changed.
//!
//! The store sits behind a mutex that is never held across an `await`, so the
//! network work of several feeds can overlap.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use futures_util::StreamExt;
use url::Url;

use crate::error::{DownloadError, LibraryError, OpmlError, StoreError};
use crate::model::{Chapter, EpisodeId, ParsedFeed, Show, ShowId};
use crate::services::cleanup::CleanupPolicy;
use crate::services::clock::{Clock, SystemClock};
use crate::services::covers::CoverCache;
use crate::services::downloads::{Downloader, Progress};
use crate::services::feeds::FeedClient;
use crate::services::opml::{self, ImportPlan};
use crate::services::{download_client, http_client};
use crate::store::{Store, SyncStats};

/// A feed fetched to be looked at before subscribing. Nothing of it is
/// stored but its cover, cached with the shows' covers so that subscribing
/// finds it there.
#[derive(Debug, Clone)]
pub struct FeedPreview {
    pub url: Url,
    pub feed: ParsedFeed,
    pub cover: Option<PathBuf>,
    /// The show, when the feed is already subscribed to.
    pub subscribed: Option<ShowId>,
}

/// A feed to import: fetched already for its preview, or not yet.
#[derive(Debug)]
pub enum ToImport {
    Previewed(Box<FeedPreview>),
    Feed(Url),
}

/// What a refresh of every show did.
#[derive(Debug, Default)]
pub struct RefreshSummary {
    pub added: usize,
    /// Shows whose feed could not be refreshed, with the reason.
    pub failed: Vec<(ShowId, LibraryError)>,
}

/// Feeds fetched at once by a refresh of everything: enough to overlap the
/// waiting, few enough to be polite to the network and to podcast hosts.
const REFRESH_AT_ONCE: usize = 4;

/// Feeds subscribed to at once by an OPML import, as a refresh fetches.
const IMPORT_AT_ONCE: usize = REFRESH_AT_ONCE;

/// Episodes downloaded at once; the others wait their turn, in the order
/// asked, so Download All Episodes does not open a connection per episode.
const DOWNLOADS_AT_ONCE: usize = 3;

pub struct Library {
    store: Mutex<Store>,
    feeds: FeedClient,
    covers: CoverCache,
    downloads: Downloader,
    download_slots: tokio::sync::Semaphore,
    clock: Arc<dyn Clock>,
}

impl Library {
    pub fn new(
        store: Store,
        feeds: FeedClient,
        covers: CoverCache,
        downloads: Downloader,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            store: Mutex::new(store),
            feeds,
            covers,
            downloads,
            download_slots: tokio::sync::Semaphore::new(DOWNLOADS_AT_ONCE),
            clock,
        }
    }

    /// The library in `data_dir` (`beacon.db`, and downloaded episodes in
    /// `downloads`), caching covers in `cache_dir/covers`. Creates the
    /// folders if needed.
    pub fn open(data_dir: &Path, cache_dir: &Path) -> Result<Self, StoreError> {
        std::fs::create_dir_all(data_dir)?;
        let store = Store::open(&data_dir.join("beacon.db"))?;
        let http = http_client();
        Ok(Self::new(
            store,
            FeedClient::new(http.clone()),
            CoverCache::new(cache_dir.join("covers"), http),
            Downloader::new(data_dir.join("downloads"), download_client()),
            Arc::new(SystemClock),
        ))
    }

    pub fn now(&self) -> jiff::Timestamp {
        self.clock.now()
    }

    /// Run `f` with the store. Keep the closure short and synchronous.
    pub fn with_store<T>(&self, f: impl FnOnce(&mut Store) -> T) -> T {
        f(&mut self.lock())
    }

    /// Subscribe to the feed at `url`. Only the newest episode starts unseen.
    pub async fn subscribe(&self, url: &Url) -> Result<ShowId, LibraryError> {
        self.subscribe_with(url, false).await
    }

    /// Subscribe to a feed the sync server lists, without recording it to
    /// be sent back.
    pub async fn subscribe_from_server(&self, url: &Url) -> Result<ShowId, LibraryError> {
        self.subscribe_with(url, true).await
    }

    async fn subscribe_with(&self, url: &Url, from_server: bool) -> Result<ShowId, LibraryError> {
        if let Some(id) = self.lock().show_id_for_feed(url)? {
            return Err(LibraryError::AlreadySubscribed(id));
        }
        let feed = self.feeds.fetch(url).await?;
        self.store_feed(url, &feed, from_server).await
    }

    /// Fetch the feed at `url` to show it before subscribing.
    pub async fn preview(&self, url: &Url) -> Result<FeedPreview, LibraryError> {
        let feed = self.feeds.fetch(url).await?;
        let cover = match &feed.show.image_url {
            Some(image) => self.covers.fetch(image).await.ok(),
            None => None,
        };
        Ok(FeedPreview {
            url: url.clone(),
            subscribed: self.lock().show_id_for_feed(url)?,
            feed,
            cover,
        })
    }

    /// Subscribe to a feed already fetched for its preview, without
    /// fetching it again.
    pub async fn subscribe_preview(&self, preview: &FeedPreview) -> Result<ShowId, LibraryError> {
        if let Some(id) = self.lock().show_id_for_feed(&preview.url)? {
            return Err(LibraryError::AlreadySubscribed(id));
        }
        self.store_feed(&preview.url, &preview.feed, false).await
    }

    async fn store_feed(
        &self,
        url: &Url,
        feed: &ParsedFeed,
        from_server: bool,
    ) -> Result<ShowId, LibraryError> {
        let now = self.clock.now();
        let id = {
            let insert = |store: &mut Store| {
                let id = store.insert_show(url, &feed.show, now)?;
                store.sync_episodes(id, &feed.episodes, now)?;
                store.mark_seen_except_newest(id)?;
                Ok(id)
            };
            let mut store = self.lock();
            if from_server {
                store.quietly(insert)?
            } else {
                insert(&mut store)?
            }
        };
        self.cache_cover(id).await;
        Ok(id)
    }

    /// Fetch the show's feed again and store new episodes. Episodes already
    /// stored keep their state; only their metadata is updated.
    pub async fn refresh(&self, id: ShowId) -> Result<SyncStats, LibraryError> {
        let show = self
            .lock()
            .show(id)?
            .ok_or(LibraryError::ShowNotFound(id))?;
        let have = self.lock().feed_validators(id)?;
        let fetched = self.feeds.fetch_changed(&show.feed_url, &have).await?;
        let now = self.clock.now();
        let Some((feed, validators)) = fetched else {
            // The server's copy is the one stored: nothing to read.
            {
                let store = self.lock();
                if store.show(id)?.is_none() {
                    return Err(LibraryError::ShowNotFound(id));
                }
                store.mark_refreshed(id, now)?;
            }
            if show.cover_path.is_none() {
                self.cache_cover(id).await;
            }
            return Ok(SyncStats::default());
        };
        let stats = {
            let mut store = self.lock();
            // Unsubscribed while its feed was fetched.
            if store.show(id)?.is_none() {
                return Err(LibraryError::ShowNotFound(id));
            }
            store.update_show(id, &feed.show, now)?;
            let stats = store.sync_episodes(id, &feed.episodes, now)?;
            // Only now that its episodes are stored.
            store.set_feed_validators(id, &validators)?;
            stats
        };
        if feed.show.image_url != show.info.image_url || show.cover_path.is_none() {
            self.cache_cover(id).await;
        }
        Ok(stats)
    }

    /// Unsubscribe from `show` and delete its downloaded episodes' files,
    /// and what unfinished downloads of them left.
    /// Returns its episodes, for the caller to cancel their downloads.
    pub fn unsubscribe(&self, show: ShowId) -> Result<Vec<EpisodeId>, StoreError> {
        self.delete_show(show, false)
    }

    /// Unsubscribe as the sync server asks, which is not sent back to it.
    pub fn unsubscribe_from_server(&self, show: ShowId) -> Result<Vec<EpisodeId>, StoreError> {
        self.delete_show(show, true)
    }

    fn delete_show(&self, show: ShowId, quietly: bool) -> Result<Vec<EpisodeId>, StoreError> {
        let deleted = {
            let mut store = self.lock();
            if quietly {
                store.quietly(|store| store.delete_show(show))?
            } else {
                store.delete_show(show)?
            }
        };
        // The episodes are gone whatever happens to their files: one that
        // cannot be deleted is left, rather than failing the unsubscribe.
        let leftovers = deleted
            .episodes
            .iter()
            .flat_map(|id| self.downloads.leftovers(*id));
        for path in deleted.downloads.iter().cloned().chain(leftovers) {
            let _ = std::fs::remove_file(path);
        }
        Ok(deleted.episodes)
    }

    /// Refresh every show, a few at a time, so a library of many feeds is
    /// not as slow as all of them added up. A feed that fails does not stop
    /// the others; only a library that cannot be read fails the whole. A
    /// show unsubscribed from meanwhile is left out, not a failure.
    pub async fn refresh_all(&self) -> Result<RefreshSummary, StoreError> {
        let shows = self.lock().shows()?;
        let mut results = futures_util::stream::iter(shows)
            .map(|show| async move { (show.id, self.refresh(show.id).await) })
            .buffer_unordered(REFRESH_AT_ONCE);
        let mut summary = RefreshSummary::default();
        while let Some((id, result)) = results.next().await {
            match result {
                Ok(stats) => summary.added += stats.added,
                Err(LibraryError::ShowNotFound(_)) => {}
                Err(err) => summary.failed.push((id, err)),
            }
        }
        Ok(summary)
    }

    /// The OPML file at `path`: its feeds, less those already subscribed
    /// to and those it repeats.
    pub fn read_opml(&self, path: &Path) -> Result<ImportPlan, OpmlError> {
        let bytes = std::fs::read(path)?;
        let feeds = opml::parse(&String::from_utf8_lossy(&bytes))?;
        let subscribed: Vec<Url> = self
            .lock()
            .shows()?
            .into_iter()
            .map(|s| s.feed_url)
            .collect();
        Ok(opml::plan(feeds, &subscribed))
    }

    /// Fetch `feeds` to show them before importing, a few at a time,
    /// telling `done` about each by its place in `feeds`, in the order they
    /// finish. One that fails does not stop the others.
    pub async fn preview_feeds(
        &self,
        feeds: Vec<Url>,
        mut done: impl FnMut(usize, Result<FeedPreview, LibraryError>),
    ) {
        let mut results = futures_util::stream::iter(feeds.into_iter().enumerate())
            .map(|(i, url)| async move { (i, self.preview(&url).await) })
            .buffer_unordered(IMPORT_AT_ONCE);
        while let Some((i, result)) = results.next().await {
            done(i, result);
        }
    }

    /// Subscribe to `feeds`, a few at a time, telling `done` about each as
    /// it finishes. A feed already fetched for its preview is not fetched
    /// again. One that fails does not stop the others.
    pub async fn import(
        &self,
        feeds: Vec<ToImport>,
        mut done: impl FnMut(Result<ShowId, LibraryError>),
    ) {
        let mut results = futures_util::stream::iter(feeds)
            .map(|feed| async move {
                match feed {
                    ToImport::Previewed(preview) => self.subscribe_preview(&preview).await,
                    ToImport::Feed(url) => self.subscribe(&url).await,
                }
            })
            .buffer_unordered(IMPORT_AT_ONCE);
        while let Some(result) = results.next().await {
            done(result);
        }
    }

    /// Every subscription, for choosing which to export.
    pub fn shows(&self) -> Result<Vec<Show>, StoreError> {
        self.lock().shows()
    }

    /// Write the subscriptions `ids` names to `path` as OPML, in the
    /// library's order. Returns how many.
    pub fn export_opml(&self, path: &Path, ids: &[ShowId]) -> Result<usize, OpmlError> {
        let shows: Vec<_> = self
            .lock()
            .shows()?
            .into_iter()
            .filter(|show| ids.contains(&show.id))
            .collect();
        std::fs::write(path, opml::write(&shows, self.clock.now()))?;
        Ok(shows.len())
    }

    /// Download every show's cover again, as after Clear Cache emptied
    /// the folder they are kept in.
    pub async fn recache_covers(&self) -> Result<(), StoreError> {
        let shows = self.lock().shows()?;
        for show in shows {
            self.cache_cover(show.id).await;
        }
        Ok(())
    }

    /// Download the show's cover. A missing cover is not an error worth
    /// reporting: the UI shows a placeholder and the next refresh tries again.
    async fn cache_cover(&self, id: ShowId) {
        let Ok(Some(show)) = self.lock().show(id) else {
            return;
        };
        let Some(image_url) = show.info.image_url else {
            return;
        };
        if let Ok(path) = self.covers.fetch(&image_url).await {
            let _ = self.lock().set_cover_path(id, &path);
        }
    }

    /// Download episode `id`, reporting to `progress`, once one of the
    /// download slots is free. Resumes a download that stopped part way;
    /// an episode already downloaded is left as it is. Returns its file.
    pub async fn download(
        &self,
        id: EpisodeId,
        progress: &Progress,
    ) -> Result<PathBuf, DownloadError> {
        let url = {
            let store = self.lock();
            let episode = store.episode(id)?.ok_or(DownloadError::NoAudio)?;
            if let Some(path) = episode.state.download_path.filter(|p| p.exists()) {
                return Ok(path);
            }
            episode
                .info
                .enclosure
                .map(|e| e.url)
                .ok_or(DownloadError::NoAudio)?
        };
        let _slot = self
            .download_slots
            .acquire()
            .await
            .map_err(|_| DownloadError::Cancelled)?;
        if progress.is_cancelled() {
            return Err(DownloadError::Cancelled);
        }
        let path = self.downloads.fetch(id, &url, progress).await?;
        let store = self.lock();
        if store.episode(id)?.is_none() {
            // Unsubscribed meanwhile: nothing would know of the file.
            drop(store);
            let _ = std::fs::remove_file(&path);
            return Err(DownloadError::Cancelled);
        }
        store.set_download(id, Some(&path), self.clock.now())?;
        Ok(path)
    }

    /// Delete the downloads `policy` finds old, leaving queued episodes
    /// and those in `keep` (the one playing). Returns how many it deleted.
    pub fn clean_downloads(
        &self,
        policy: CleanupPolicy,
        keep: &[EpisodeId],
    ) -> Result<usize, StoreError> {
        if !policy.enabled {
            return Ok(0);
        }
        let now = self.clock.now();
        let old: Vec<EpisodeId> = {
            let store = self.lock();
            let queue = store.queue()?;
            store
                .downloaded_episodes()?
                .into_iter()
                .filter(|e| policy.expired(e, now))
                .map(|e| e.id)
                .filter(|id| !queue.contains(id) && !keep.contains(id))
                .collect()
        };
        self.delete_downloads(&old)
    }

    /// Delete the downloaded files of `ids` and forget them; a file
    /// already gone is forgotten too. Returns how many were downloaded.
    pub fn delete_downloads(&self, ids: &[EpisodeId]) -> Result<usize, StoreError> {
        let store = self.lock();
        let mut gone = Vec::new();
        let mut failed = None;
        for id in ids {
            let Some(path) = store.episode(*id)?.and_then(|e| e.state.download_path) else {
                continue;
            };
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    failed = Some(err);
                    break;
                }
            }
            gone.push(*id);
        }
        // Those deleted before a failure are forgotten all the same, in
        // one write rather than one each.
        store.forget_downloads(&gone, self.clock.now())?;
        match failed {
            Some(err) => Err(err.into()),
            None => Ok(gone.len()),
        }
    }

    /// The episode's own cover, downloaded once and then kept with the
    /// shows' covers. `None` when it has no image of its own, or the same
    /// image as its show (GNOME Podcasts' rule), or the image cannot be
    /// fetched: the show's cover stands in.
    pub async fn episode_cover(&self, id: EpisodeId) -> Result<Option<PathBuf>, StoreError> {
        let (episode_image, show_image) = {
            let store = self.lock();
            let Some(episode) = store.episode(id)? else {
                return Ok(None);
            };
            let show_image = store.show(episode.show_id)?.and_then(|s| s.info.image_url);
            (episode.info.image_url, show_image)
        };
        let Some(url) = episode_image.filter(|url| Some(url) != show_image.as_ref()) else {
            return Ok(None);
        };
        Ok(self.covers.fetch(&url).await.ok())
    }

    /// The episode's chapters: those the feed carries, or else those of its
    /// chapters file, fetched the first time and then kept.
    pub async fn chapters(&self, id: EpisodeId) -> Result<Vec<Chapter>, LibraryError> {
        let (stored, url) = {
            let store = self.lock();
            let stored = store.chapters(id)?;
            let url = store.episode(id)?.and_then(|e| e.info.chapters_url);
            (stored, url)
        };
        let Some(url) = url.filter(|_| stored.is_empty()) else {
            return Ok(stored);
        };
        let chapters = self.feeds.fetch_chapters(&url).await?;
        self.lock().replace_chapters(id, &chapters)?;
        Ok(chapters)
    }

    fn lock(&self) -> MutexGuard<'_, Store> {
        // A panic while holding the lock cannot leave SQLite inconsistent:
        // every multi-step write is a transaction.
        self.store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
