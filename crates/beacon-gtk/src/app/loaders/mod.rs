// SPDX-License-Identifier: GPL-3.0-or-later

//! Reading the view models (`ui/models.rs`) from the store, on the
//! window's blocking workers (`app/library.rs`): the views never read it.

use std::collections::{HashMap, HashSet};

use beacon_core::StoreError;
use beacon_core::browse::{self, RecencyGroup};
use beacon_core::model::{Episode, EpisodeId, Show, ShowId, ShowPrefs, SortOrder};
use beacon_core::store::Store;
use jiff::{SignedDuration, Timestamp, tz::TimeZone};

use crate::ui::models::{EpisodeItem, ShowCard, ShowPageData, arrange};

pub(super) mod queue;
pub(super) mod search;

/// What turning episodes into items needs: their shows and the queue.
pub(super) struct Context {
    shows: HashMap<ShowId, Show>,
    queue: Vec<EpisodeId>,
}

impl Context {
    pub(super) fn load(store: &Store) -> Result<Self, StoreError> {
        Ok(Self {
            shows: store.shows()?.into_iter().map(|s| (s.id, s)).collect(),
            queue: store.queue()?,
        })
    }

    pub(super) fn queue(&self) -> &[EpisodeId] {
        &self.queue
    }

    pub(super) fn show_title(&self, id: ShowId) -> Option<&str> {
        self.shows.get(&id).map(|s| s.info.title.as_str())
    }

    /// Episode `id` as an item, if the store has it.
    pub(super) fn stored_item(
        &self,
        store: &Store,
        id: EpisodeId,
    ) -> Result<Option<EpisodeItem>, StoreError> {
        Ok(store.episode(id)?.map(|episode| self.item(episode)))
    }

    pub(super) fn item(&self, episode: Episode) -> EpisodeItem {
        let show = self.shows.get(&episode.show_id);
        EpisodeItem {
            show_title: show.map(|s| s.info.title.clone()).unwrap_or_default(),
            cover: show.and_then(|s| s.cover_path.clone()),
            in_queue: self.queue.contains(&episode.id),
            episode,
        }
    }
}

pub(super) fn show_cards(store: &Store) -> Result<Vec<ShowCard>, StoreError> {
    let counts = store.new_counts()?;
    Ok(store
        .shows()?
        .into_iter()
        .map(|show| ShowCard {
            new_count: counts.get(&show.id).copied().unwrap_or(0),
            id: show.id,
            title: show.info.title,
            author: show.info.author,
            cover: show.cover_path,
        })
        .collect())
}

/// The New view: recent episodes of every show that pass `prefs`' filters,
/// with their recency group. Newest first puts Today first; oldest first
/// reverses the groups and the episodes in them.
pub(super) fn new_items(
    store: &Store,
    now: Timestamp,
    prefs: ShowPrefs,
) -> Result<Vec<(RecencyGroup, EpisodeItem)>, StoreError> {
    let context = Context::load(store)?;
    let local = TimeZone::system();
    let today = now.to_zoned_datetime(local.clone()).date();
    // A day of slack so the oldest local day is complete.
    let since = now - SignedDuration::from_hours(24 * (browse::NEW_VIEW_DAYS + 1));
    let mut items: Vec<_> = store
        .recent_episodes(since)?
        .into_iter()
        .filter(|e| prefs.accepts(e))
        .filter_map(|episode| {
            let published = episode
                .info
                .published?
                .to_zoned_datetime(local.clone())
                .date();
            let group = browse::recency_group(published, today)?;
            Some((group, context.item(episode)))
        })
        .collect();
    if prefs.order == SortOrder::OldestFirst {
        items.reverse();
    }
    Ok(items)
}

/// The podcast page, its episodes narrowed to those matching `query` (the
/// page's search) when there is one.
pub(super) fn show_page(
    store: &Store,
    id: ShowId,
    query: Option<&str>,
) -> Result<Option<ShowPageData>, StoreError> {
    let context = Context::load(store)?;
    let Some(show) = context.shows.get(&id).cloned() else {
        return Ok(None);
    };
    let prefs = store.show_prefs(id)?;
    let all = store.episodes(id)?;
    let all_played = !all.is_empty() && all.iter().all(|e| e.state.played);
    let to_download = all
        .iter()
        .filter(|e| e.info.enclosure.is_some() && e.state.download_path.is_none())
        .map(|e| e.id)
        .collect();
    let matches: Option<HashSet<EpisodeId>> = match query {
        Some(query) => Some(store.search_show_episodes(id, query)?.into_iter().collect()),
        None => None,
    };
    let episodes: Vec<Episode> = all
        .into_iter()
        .filter(|e| prefs.accepts(e))
        .filter(|e| matches.as_ref().is_none_or(|m| m.contains(&e.id)))
        .collect();
    let (seasons, episodes) = arrange(episodes, prefs, |e| context.item(e));
    Ok(Some(ShowPageData {
        show,
        prefs,
        seasons,
        episodes,
        all_played,
        to_download,
        query: query.map(str::to_owned),
    }))
}

/// The Favorites section, newest first.
pub(super) fn favorite_items(store: &Store) -> Result<Vec<EpisodeItem>, StoreError> {
    let context = Context::load(store)?;
    Ok(store
        .favorite_episodes()?
        .into_iter()
        .map(|e| context.item(e))
        .collect())
}

/// The Downloaded section, newest first.
pub(super) fn downloaded_items(store: &Store) -> Result<Vec<EpisodeItem>, StoreError> {
    let context = Context::load(store)?;
    Ok(store
        .downloaded_episodes()?
        .into_iter()
        .map(|e| context.item(e))
        .collect())
}

/// One episode with its show, for the details pane.
pub(super) fn episode_item(
    store: &Store,
    id: EpisodeId,
) -> Result<Option<EpisodeItem>, StoreError> {
    Context::load(store)?.stored_item(store, id)
}

#[cfg(test)]
mod tests {
    use beacon_core::model::{EpisodeFilter, EpisodeInfo, ShowInfo};
    use beacon_core::store::Store;
    use jiff::Timestamp;
    use url::Url;

    use super::*;

    fn store_with_recent_episodes(now: Timestamp) -> Store {
        let mut store = Store::open_in_memory().unwrap();
        let url = Url::parse("https://example.com/feed.xml").unwrap();
        let show = store.insert_show(&url, &ShowInfo::default(), now).unwrap();
        let episodes: Vec<_> = [(1, "today"), (2, "two days ago"), (10, "ten days ago")]
            .into_iter()
            .map(|(days, title)| beacon_core::model::ParsedEpisode {
                info: EpisodeInfo {
                    guid: title.into(),
                    title: title.into(),
                    published: Some(now - SignedDuration::from_hours(24 * (days - 1))),
                    ..Default::default()
                },
                chapters: Vec::new(),
            })
            .collect();
        store.sync_episodes(show, &episodes, now).unwrap();
        store
    }

    fn titles(items: &[(RecencyGroup, EpisodeItem)]) -> Vec<&str> {
        items
            .iter()
            .map(|(_, i)| i.episode.info.title.as_str())
            .collect()
    }

    #[test]
    fn new_sorts_both_ways_and_filters() {
        let now = "2026-11-02T12:00:00Z".parse::<jiff::Timestamp>().unwrap();
        let store = store_with_recent_episodes(now);

        let newest = new_items(&store, now, ShowPrefs::default()).unwrap();
        assert_eq!(titles(&newest), ["today", "two days ago", "ten days ago"]);
        assert_eq!(newest[0].0, RecencyGroup::Today);

        let oldest = ShowPrefs {
            order: SortOrder::OldestFirst,
            ..Default::default()
        };
        let oldest = new_items(&store, now, oldest).unwrap();
        assert_eq!(titles(&oldest), ["ten days ago", "two days ago", "today"]);
        assert_eq!(oldest[0].0, RecencyGroup::LastWeek);

        let played = ShowPrefs {
            played: EpisodeFilter::Played,
            ..Default::default()
        };
        assert!(new_items(&store, now, played).unwrap().is_empty());
    }
}
