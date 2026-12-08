// SPDX-License-Identifier: GPL-3.0-or-later

//! What plays next, read from the store: the Queue view's three groups, and
//! the episode Next and auto-continue go to (`beacon_core::queue`). The
//! source list is read again in the order its view shows it, filters and
//! sort included, so what follows is what the user saw follow.

use std::cmp::Reverse;

use beacon_core::StoreError;
use beacon_core::model::{Episode, EpisodeId, ShowPrefs};
use beacon_core::queue::{self, Source, UpNext};
use beacon_core::store::Store;
use jiff::Timestamp;

use super::Context;
use crate::navigation::Location;
use crate::ui::labels;
use crate::ui::models::{EpisodeItem, QueueData, arrange};

/// "Next from" shows this many of the source list, as the mockup does.
pub(in crate::app) const FROM_SOURCE_SHOWN: usize = 10;

/// Where a list's order comes from when it is read again.
#[derive(Debug, Clone, Copy)]
pub(in crate::app) struct Lists {
    pub now: Timestamp,
    pub new_prefs: ShowPrefs,
}

/// The ids of `source`'s list, in the order its view shows them, with
/// `current` kept in its place even if the list's filters now leave it out:
/// played to the end, it is no longer Unplayed, and what follows it is
/// still what followed it.
fn source_ids(
    store: &Store,
    context: &Context,
    source: Source,
    lists: Lists,
    current: Option<EpisodeId>,
) -> Result<Vec<EpisodeId>, StoreError> {
    let kept =
        |prefs: ShowPrefs, episode: &Episode| Some(episode.id) == current || prefs.accepts(episode);
    Ok(match source {
        Source::New => {
            let unfiltered = ShowPrefs {
                order: lists.new_prefs.order,
                ..ShowPrefs::default()
            };
            super::new_items(store, lists.now, unfiltered)?
                .into_iter()
                .map(|(_, item)| item.episode)
                .filter(|episode| kept(lists.new_prefs, episode))
                .map(|episode| episode.id)
                .collect()
        }
        Source::Show(id) => {
            let prefs = store.show_prefs(id)?;
            let episodes = store
                .episodes(id)?
                .into_iter()
                .filter(|episode| kept(prefs, episode))
                .collect();
            match arrange(episodes, prefs, |e| context.item(e)) {
                (Some(seasons), _) => seasons
                    .into_iter()
                    .flat_map(|s| s.episodes)
                    .map(|item| item.episode.id)
                    .collect(),
                (None, items) => items.into_iter().map(|i| i.episode.id).collect(),
            }
        }
        Source::Favorites => with_current(store, &store.favorite_episodes()?, current)?,
        Source::Downloaded => with_current(store, &store.downloaded_episodes()?, current)?,
    })
}

/// The ids of `list`, newest first as Favorites and Downloaded show it,
/// with `current` in its place even once it has left the list
/// (unfavourited, or its download deleted, while it plays).
fn with_current(
    store: &Store,
    list: &[Episode],
    current: Option<EpisodeId>,
) -> Result<Vec<EpisodeId>, StoreError> {
    let mut ids: Vec<EpisodeId> = list.iter().map(|e| e.id).collect();
    let left = current.filter(|id| !ids.contains(id));
    if let Some(id) = left
        && let Some(episode) = store.episode(id)?
    {
        // The store's order: `published_at DESC, id DESC`, undated last.
        let key = |e: &Episode| (Reverse(e.info.published), Reverse(e.id.0));
        let at = list.partition_point(|e| key(e) < key(&episode));
        ids.insert(at, id);
    }
    Ok(ids)
}

fn up_next(
    store: &Store,
    context: &Context,
    current: Option<EpisodeId>,
    source: Option<Source>,
    lists: Lists,
) -> Result<UpNext, StoreError> {
    let source = match source {
        Some(source) => source_ids(store, context, source, lists, current)?,
        None => Vec::new(),
    };
    Ok(queue::up_next(context.queue(), &source, current))
}

/// The episode after `current`: the queue's first, else the next in its
/// source list.
pub(in crate::app) fn next_item(
    store: &Store,
    current: Option<EpisodeId>,
    source: Option<Source>,
    lists: Lists,
) -> Result<Option<EpisodeItem>, StoreError> {
    let context = Context::load(store)?;
    let next = up_next(store, &context, current, source, lists)?;
    match next.first() {
        Some(id) => context.stored_item(store, id),
        None => Ok(None),
    }
}

/// The Queue view's groups: `playing` as Now Playing, and what follows
/// `after`, the playing episode or else the last played.
pub(in crate::app) fn queue_data(
    store: &Store,
    playing: Option<EpisodeId>,
    after: Option<EpisodeId>,
    source: Option<Source>,
    lists: Lists,
) -> Result<QueueData, StoreError> {
    let context = Context::load(store)?;
    let next = up_next(store, &context, after, source, lists)?;
    let items = |ids: &[EpisodeId]| -> Result<Vec<EpisodeItem>, StoreError> {
        let mut items = Vec::new();
        for id in ids {
            items.extend(context.stored_item(store, *id)?);
        }
        Ok(items)
    };
    let now_playing = match playing {
        Some(id) => context.stored_item(store, id)?,
        None => None,
    };
    let shown = &next.from_source[..next.from_source.len().min(FROM_SOURCE_SHOWN)];
    let following = match next.first() {
        Some(id) => context.stored_item(store, id)?,
        None => None,
    };
    Ok(QueueData {
        now_playing,
        queued: items(&next.queued)?,
        from_source: items(shown)?,
        source_name: source.map(|source| source_name(&context, source)),
        next: following,
    })
}

fn source_name(context: &Context, source: Source) -> String {
    match source {
        Source::New => labels::title(Location::New),
        Source::Favorites => labels::title(Location::Favorites),
        Source::Downloaded => labels::title(Location::Downloaded),
        Source::Show(id) => context.show_title(id).unwrap_or_default().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use beacon_core::model::{EpisodeInfo, ParsedEpisode, ShowInfo};
    use jiff::SignedDuration;
    use url::Url;

    use super::*;

    /// A show of three episodes a day apart, the newest first on its page.
    fn library() -> (Store, beacon_core::model::ShowId, Vec<EpisodeId>, Lists) {
        let now = "2026-11-02T12:00:00Z".parse::<jiff::Timestamp>().unwrap();
        let mut store = Store::open_in_memory().unwrap();
        let url = Url::parse("https://example.com/feed.xml").unwrap();
        let info = ShowInfo {
            title: "The Long Signal".into(),
            ..Default::default()
        };
        let show = store.insert_show(&url, &info, now).unwrap();
        let episodes: Vec<_> = (1..=3)
            .map(|day| ParsedEpisode {
                info: EpisodeInfo {
                    guid: format!("e{day}"),
                    title: format!("Day {day}"),
                    published: Some(now - SignedDuration::from_hours(24 * (3 - day))),
                    ..Default::default()
                },
                chapters: Vec::new(),
            })
            .collect();
        store.sync_episodes(show, &episodes, now).unwrap();
        // Newest first, as the page shows them.
        let ids = store.episodes(show).unwrap().iter().map(|e| e.id).collect();
        let lists = Lists {
            now,
            new_prefs: ShowPrefs::default(),
        };
        (store, show, ids, lists)
    }

    fn title(item: Option<EpisodeItem>) -> Option<String> {
        item.map(|i| i.episode.info.title)
    }

    #[test]
    fn next_plays_the_queue_then_the_rest_of_the_page() {
        let (store, show, ids, lists) = library();
        let source = Some(Source::Show(show));
        let page: Vec<_> = ids;
        // The newest playing: the next on its page follows.
        assert_eq!(
            title(next_item(&store, Some(page[0]), source, lists).unwrap()),
            Some("Day 2".into())
        );
        // A queued episode comes first.
        store.enqueue(page[2]).unwrap();
        assert_eq!(
            title(next_item(&store, Some(page[0]), source, lists).unwrap()),
            Some("Day 1".into())
        );
        let data = queue_data(&store, Some(page[0]), Some(page[0]), source, lists).unwrap();
        assert_eq!(data.queued.len(), 1);
        assert_eq!(
            title(data.from_source.first().cloned()),
            Some("Day 2".into())
        );
        assert_eq!(data.source_name.as_deref(), Some("The Long Signal"));
        assert_eq!(title(data.next), Some("Day 1".into()));

        // The last on the page, nothing queued: nothing next.
        store.dequeue(page[2]).unwrap();
        let last = queue_data(&store, Some(page[2]), Some(page[2]), source, lists).unwrap();
        assert!(last.next.is_none());
        assert_eq!(
            next_item(&store, Some(page[2]), source, lists).unwrap(),
            None
        );
    }

    /// Finishing an episode marks it played; a list showing only unplayed
    /// ones carries on after it, not from its top.
    #[test]
    fn a_filtered_list_carries_on_after_an_episode_played_to_the_end() {
        let (store, show, page, lists) = library();
        let unplayed = ShowPrefs {
            played: beacon_core::model::EpisodeFilter::Unplayed,
            ..Default::default()
        };
        store.set_show_prefs(show, unplayed).unwrap();
        store.finish(page[1], lists.now).unwrap();
        let source = Some(Source::Show(show));
        assert_eq!(
            title(next_item(&store, Some(page[1]), source, lists).unwrap()),
            Some("Day 1".into())
        );
        let lists = Lists {
            new_prefs: unplayed,
            ..lists
        };
        assert_eq!(
            title(next_item(&store, Some(page[1]), Some(Source::New), lists).unwrap()),
            Some("Day 1".into())
        );
        let data = queue_data(&store, None, Some(page[1]), source, lists).unwrap();
        assert_eq!(title(data.next), Some("Day 1".into()));
    }

    /// Unfavouriting the playing episode, or deleting its download, takes
    /// it out of Favorites or Downloaded; what follows it there is still
    /// what followed it, not the list's top.
    #[test]
    fn favorites_and_downloaded_carry_on_after_an_episode_that_left_them() {
        let (store, _, page, lists) = library();
        for id in &page {
            store.set_favorite(*id, true).unwrap();
            store
                .set_download(*id, Some(std::path::Path::new("/x.mp3")), lists.now)
                .unwrap();
        }
        store.set_favorite(page[1], false).unwrap();
        store.set_download(page[1], None, lists.now).unwrap();
        for source in [Source::Favorites, Source::Downloaded] {
            assert_eq!(
                title(next_item(&store, Some(page[1]), Some(source), lists).unwrap()),
                Some("Day 1".into()),
                "{source:?}"
            );
        }
    }
}
