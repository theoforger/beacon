// SPDX-License-Identifier: GPL-3.0-or-later

//! One sync (`docs/specs/sync.md`, A sync): pull subscriptions, then
//! episode actions, then push what changed here, then clear what was sent.
//! The server's timestamps (less a second of overlap) become the next
//! `since`, never the local clock.

use std::collections::HashSet;
use std::sync::Arc;

use url::Url;

use super::{ActionKind, EpisodeAction, SyncBackend, normalize_url};
use crate::error::{FeedError, LibraryError, StoreError, SyncError};
use crate::model::ShowId;
use crate::services::library::Library;
use crate::store::{Applied, PendingMark, Store, SyncAccount};

/// Actions sent in one request, so a first sync of a large library does
/// not make one huge body.
const ACTIONS_PER_REQUEST: usize = 500;

/// How far each `since` reaches back before the server's time.
const SINCE_OVERLAP_SECS: i64 = 1;

/// What a sync did.
#[derive(Debug, Default)]
pub struct SyncSummary {
    /// Shows subscribed to and unsubscribed from, as the server asked.
    pub subscribed: usize,
    pub unsubscribed: usize,
    /// Episodes whose position or played state the server changed.
    pub episodes: usize,
    /// Changes sent to the server.
    pub sent_subscriptions: usize,
    pub sent_actions: usize,
    /// Actions for episodes not in the library, even after a refresh.
    pub dropped: usize,
    /// Feeds the server lists that could not be subscribed to.
    pub failed: Vec<(String, LibraryError)>,
}

impl SyncSummary {
    /// Whether the library changed, so the views need reloading.
    pub fn changed_library(&self) -> bool {
        self.subscribed + self.unsubscribed + self.episodes > 0
    }
}

/// Syncs the library with a server, one sync at a time: one asked for
/// while another runs waits, then sends what changed meanwhile.
pub struct SyncService {
    library: Arc<Library>,
    running: tokio::sync::Mutex<()>,
}

impl SyncService {
    pub fn new(library: Arc<Library>) -> Self {
        Self {
            library,
            running: tokio::sync::Mutex::new(()),
        }
    }

    pub fn library(&self) -> &Arc<Library> {
        &self.library
    }

    /// Sync with `backend`. Fails with `NotConfigured` while signed out or
    /// with the Sync switch off, and when the account logs out while it
    /// runs: it then stops, and changes nothing more here.
    pub async fn sync(&self, backend: &impl SyncBackend) -> Result<SyncSummary, SyncError> {
        let _one_at_a_time = self.running.lock().await;
        let library = &self.library;
        let (account, mark) = library
            .with_store(|store| {
                let Some(account) = store.sync_account()?.filter(|account| account.active) else {
                    return Ok(None);
                };
                if account.is_first_sync() {
                    store.record_library()?;
                }
                Ok::<_, StoreError>(Some((account, store.pending_mark()?)))
            })?
            .ok_or(SyncError::NotConfigured)?;
        let result = self.sync_as(backend, &account, mark).await;
        // A request failing once the account is gone (its app password
        // revoked, say) is no error to show.
        match result {
            Err(_) if !library.with_store(|store| store.is_signed_in_as(mark))? => {
                Err(SyncError::NotConfigured)
            }
            result => result,
        }
    }

    /// Run `f` on the store, unless the login `mark` was taken under has
    /// logged out: then the sync stops with `NotConfigured`.
    fn signed_in<T>(
        &self,
        mark: PendingMark,
        f: impl FnOnce(&mut Store) -> Result<T, StoreError>,
    ) -> Result<T, SyncError> {
        self.library.with_store(|store| {
            if !store.is_signed_in_as(mark)? {
                return Err(SyncError::NotConfigured);
            }
            Ok(f(store)?)
        })
    }

    /// Stop, before a request, once the login `mark` was taken under has
    /// logged out.
    fn check_signed_in(&self, mark: PendingMark) -> Result<(), SyncError> {
        self.signed_in(mark, |_| Ok(()))
    }

    async fn sync_as(
        &self,
        backend: &impl SyncBackend,
        account: &SyncAccount,
        mark: PendingMark,
    ) -> Result<SyncSummary, SyncError> {
        let library = &self.library;
        let first = account.is_first_sync();
        let mut summary = SyncSummary::default();

        // 1. Subscriptions.
        let since = account.subscriptions_since.filter(|_| !first);
        // Compared with the library's addresses, so written as it writes them.
        let mut subscriptions = backend.subscriptions(since).await?;
        subscriptions.changes.normalize();
        for feed in &subscriptions.changes.add {
            self.check_signed_in(mark)?;
            self.subscribe(feed, &mut summary).await?;
        }
        // The first sync is a union: nothing local is removed.
        if !first {
            for feed in &subscriptions.changes.remove {
                self.unsubscribe(mark, feed, &mut summary)?;
            }
        }

        // 2. Episode actions, oldest first, so the latest wins.
        let since = account.actions_since.filter(|_| !first);
        let mut update = backend.episode_actions(since).await?;
        for action in &mut update.actions {
            action.podcast = normalize_url(&action.podcast);
        }
        let mut plays: Vec<&EpisodeAction> = update
            .actions
            .iter()
            .filter(|a| a.action == ActionKind::Play)
            .collect();
        plays.sort_by_key(|a| a.timestamp);
        let mut unmatched = Vec::new();
        for action in plays {
            match self.signed_in(mark, |store| store.apply_play(action))? {
                Applied::Changed(_) => summary.episodes += 1,
                Applied::Same(_) | Applied::LocalNewer | Applied::Echo => {}
                Applied::Unmatched(Some(show)) => unmatched.push((show, action)),
                Applied::Unmatched(None) => summary.dropped += 1,
            }
        }

        // 3. Push, leaving out what the server already has, straight after
        // the fetch: another device fetching meanwhile takes the server's
        // time as its `since`, and an action dated before that never
        // reaches it. Each action is dated no earlier than the latest time
        // the server has given.
        let mut server_time = update.timestamp;
        let mut changes = self.signed_in(mark, |store| store.pending_subscriptions(mark))?;
        let server = &subscriptions.changes;
        changes.add.retain(|feed| !server.add.contains(feed));
        changes.remove.retain(|feed| !server.remove.contains(feed));
        if !changes.is_empty() {
            self.check_signed_in(mark)?;
            let accepted = backend.push_subscriptions(&changes).await?;
            server_time = server_time.max(accepted);
            summary.sent_subscriptions = changes.add.len() + changes.remove.len();
        }
        let plays = self.signed_in(mark, |store| store.pending_plays(mark))?;
        for chunk in plays.chunks(ACTIONS_PER_REQUEST) {
            let actions: Vec<EpisodeAction> =
                chunk.iter().map(|play| play.action(server_time)).collect();
            self.check_signed_in(mark)?;
            let accepted = backend.push_episode_actions(&actions).await?;
            // The next sync fetches them back; their echo changes nothing.
            self.signed_in(mark, |store| store.record_sent(mark, &actions))?;
            server_time = server_time.max(accepted);
            summary.sent_actions += actions.len();
        }

        // An episode the feed has gained since the last refresh: refresh
        // its show once, then try again. After the push, which a slow feed
        // would otherwise hold up.
        let stale: HashSet<ShowId> = unmatched.iter().map(|(show, _)| *show).collect();
        for show in stale {
            // A feed that cannot be fetched leaves its actions unmatched.
            let _ = library.refresh(show).await;
        }
        for (_, action) in unmatched {
            match self.signed_in(mark, |store| store.apply_play(action))? {
                Applied::Changed(_) => summary.episodes += 1,
                Applied::Same(_) | Applied::LocalNewer | Applied::Echo => {}
                Applied::Unmatched(_) => summary.dropped += 1,
            }
        }

        // 4. Clear what was sent; the server's times, less a second, are
        // the next `since`: a change another device sent in the same second
        // as this fetch is not missed, and one seen twice changes nothing.
        let now = library.now();
        let finished = library.with_store(|store| {
            store.finish_sync(
                mark,
                subscriptions.timestamp - SINCE_OVERLAP_SECS,
                update.timestamp - SINCE_OVERLAP_SECS,
                now,
            )
        })?;
        if !finished {
            return Err(SyncError::NotConfigured);
        }
        Ok(summary)
    }

    /// A feed the server added. A local remove still pending wins.
    async fn subscribe(&self, feed: &str, summary: &mut SyncSummary) -> Result<(), SyncError> {
        if self
            .library
            .with_store(|store| store.pending_subscription(feed))?
            == Some(false)
        {
            return Ok(());
        }
        let Ok(url) = Url::parse(feed) else {
            summary
                .failed
                .push((feed.to_owned(), LibraryError::Feed(bad_url(feed))));
            return Ok(());
        };
        match self.library.subscribe_from_server(&url).await {
            Ok(_) => summary.subscribed += 1,
            Err(LibraryError::AlreadySubscribed(_)) => {}
            Err(LibraryError::Store(err)) => return Err(err.into()),
            Err(err) => summary.failed.push((feed.to_owned(), err)),
        }
        Ok(())
    }

    /// A feed the server removed. A local add still pending wins.
    fn unsubscribe(
        &self,
        mark: PendingMark,
        feed: &str,
        summary: &mut SyncSummary,
    ) -> Result<(), SyncError> {
        let Ok(url) = Url::parse(feed) else {
            return Ok(());
        };
        let show = self.signed_in(mark, |store| {
            if store.pending_subscription(feed)? == Some(true) {
                return Ok(None);
            }
            store.show_id_for_feed(&url)
        })?;
        if let Some(show) = show {
            // Outside the store's lock, which deleting the files takes.
            self.library.unsubscribe_from_server(show)?;
            summary.unsubscribed += 1;
        }
        Ok(())
    }
}

fn bad_url(feed: &str) -> FeedError {
    FeedError::Parse(format!("not a feed address: {feed}"))
}
