// SPDX-License-Identifier: GPL-3.0-or-later

//! The Queue section, laid out as the mockup's: Now Playing, then Next in
//! Queue with its count and total time, then Next from the list the playing
//! episode was started from (at most ten). Each group is a card under its
//! heading, as New's groups are. What follows is worked out in
//! `beacon_core::queue`.

use std::time::Duration;

use gettextrs::gettext;

use super::list::Listing;
use crate::ui::format;
use crate::ui::models::{EpisodeItem, QueueData};
use crate::ui::widgets::episode_list::Entry;

/// The Queue's list.
pub fn listing(data: &QueueData) -> Listing {
    Listing {
        entries: entries(data),
        items: drawn(data),
        empty: (
            gettext("Queue Is Empty"),
            gettext("Add episodes to the queue to play them next"),
        ),
    }
}

/// The episodes the Queue draws, in its order: what selection and its
/// search take. Next from only under a list's name, and nothing at all
/// when nothing plays and nothing is queued, as `entries` draws it.
pub fn drawn(data: &QueueData) -> Vec<EpisodeItem> {
    if data.now_playing.is_none() && data.queued.is_empty() {
        return Vec::new();
    }
    let from_source = match data.source_name {
        Some(_) => data.from_source.as_slice(),
        None => &[],
    };
    data.now_playing
        .iter()
        .chain(&data.queued)
        .chain(from_source)
        .cloned()
        .collect()
}

/// The groups as list entries, with New's spacing: 32px above the first
/// heading, 24px between groups, 32px at the end. Nothing when nothing
/// plays and nothing is queued.
fn entries(data: &QueueData) -> Vec<Entry> {
    // Each group's title and episodes, and whether they can be reordered:
    // only the queue's.
    let mut groups: Vec<(String, Vec<EpisodeItem>, bool)> = Vec::new();
    if let Some(now) = &data.now_playing {
        groups.push((gettext("Now Playing"), vec![now.clone()], false));
    }
    if !data.queued.is_empty() {
        groups.push((queued_title(&data.queued), data.queued.clone(), true));
    }
    if let (false, Some(name)) = (data.from_source.is_empty(), &data.source_name) {
        groups.push((
            gettext("Next from {list}").replace("{list}", name),
            data.from_source.clone(),
            false,
        ));
    }
    if groups.is_empty() || (data.now_playing.is_none() && data.queued.is_empty()) {
        return Vec::new();
    }
    let mut entries = Vec::new();
    for (i, (title, items, movable)) in groups.iter().enumerate() {
        entries.push(Entry::Heading {
            title: title.clone(),
            fold: None,
            top: if i == 0 { 32 } else { 24 },
        });
        if *movable {
            entries.push(Entry::QueueCard {
                items: items.clone(),
                // Translators: how a screen reader names the queued
                // episodes' card in the Queue.
                label: gettext("Next in Queue"),
            });
        } else {
            entries.extend(Entry::card(items));
        }
    }
    entries.push(Entry::Space(32));
    entries
}

/// "Next in Queue • 3 Episodes • 2 h 5 min", as the mockup has it; the
/// time leaves out episodes of unknown length.
fn queued_title(queued: &[EpisodeItem]) -> String {
    let total: Duration = queued.iter().filter_map(|i| i.episode.info.duration).sum();
    [
        gettext("Next in Queue"),
        format::episodes_and_length(queued.len(), total),
    ]
    .join(&gettext(" • "))
}

#[cfg(test)]
mod tests {
    use beacon_core::model::EpisodeId;

    use super::*;
    use crate::ui::episode_actions::item;

    fn episode(id: i64, minutes: u64) -> EpisodeItem {
        let mut item = item();
        item.episode.id = EpisodeId(id);
        item.episode.info.duration = Some(Duration::from_secs(minutes * 60));
        item
    }

    fn headings(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .filter_map(|e| match e {
                Entry::Heading { title, .. } => Some(title.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_groups_follow_the_mockup() {
        let data = QueueData {
            now_playing: Some(episode(1, 30)),
            queued: vec![episode(2, 45), episode(3, 80)],
            from_source: vec![episode(4, 10)],
            source_name: Some("New".into()),
            next: None,
        };
        assert_eq!(
            headings(&entries(&data)),
            [
                "Now Playing",
                "Next in Queue • 2 Episodes • 2 h 5 min",
                "Next from New"
            ]
        );
    }

    #[test]
    fn only_the_queue_can_be_reordered() {
        let data = QueueData {
            now_playing: Some(episode(1, 30)),
            queued: vec![episode(2, 45), episode(3, 80)],
            from_source: vec![episode(4, 10)],
            source_name: Some("New".into()),
            next: None,
        };
        let shown: Vec<_> = entries(&data)
            .iter()
            .filter_map(|e| match e {
                Entry::Episode { item, .. } => Some(vec![item.episode.id.0]),
                Entry::QueueCard { items, .. } => {
                    Some(items.iter().map(|i| i.episode.id.0).collect())
                }
                _ => None,
            })
            .collect();
        // The queue as one card; the others as rows of their own.
        assert_eq!(shown, [vec![1], vec![2, 3], vec![4]]);
        assert!(
            entries(&data)
                .iter()
                .any(|e| matches!(e, Entry::QueueCard { items, .. } if items.len() == 2))
        );
    }

    fn ids(items: &[EpisodeItem]) -> Vec<i64> {
        items.iter().map(|i| i.episode.id.0).collect()
    }

    #[test]
    fn select_all_and_search_take_only_the_episodes_drawn() {
        // Nothing plays and nothing is queued: Queue Is Empty, even with a
        // list to carry on from.
        let empty = QueueData {
            from_source: vec![episode(4, 10)],
            source_name: Some("New".into()),
            ..Default::default()
        };
        assert_eq!(ids(&listing(&empty).items), Vec::<i64>::new());
        // A list without a name draws no Next from.
        let nameless = QueueData {
            now_playing: Some(episode(1, 30)),
            from_source: vec![episode(4, 10)],
            ..Default::default()
        };
        assert_eq!(ids(&listing(&nameless).items), [1]);
        let full = QueueData {
            now_playing: Some(episode(1, 30)),
            queued: vec![episode(2, 45)],
            from_source: vec![episode(4, 10)],
            source_name: Some("New".into()),
            next: None,
        };
        assert_eq!(ids(&listing(&full).items), [1, 2, 4]);
    }

    #[test]
    fn an_empty_queue_with_nothing_playing_is_empty() {
        let data = QueueData {
            from_source: vec![episode(4, 10)],
            source_name: Some("New".into()),
            ..Default::default()
        };
        assert!(entries(&data).is_empty());
        let playing = QueueData {
            now_playing: Some(episode(1, 30)),
            ..Default::default()
        };
        assert_eq!(headings(&entries(&playing)), ["Now Playing"]);
    }
}
