// SPDX-License-Identifier: GPL-3.0-or-later

//! The New section: recent episodes of every show, a card per recency group
//! under its heading (as GNOME Podcasts' home view). The content header's
//! filter button sorts and filters it, as on podcast pages.

use beacon_core::browse::RecencyGroup;
use beacon_core::model::{DownloadFilter, EpisodeFilter, ShowPrefs};
use gettextrs::gettext;

use super::list::Listing;
use crate::ui::format;
use crate::ui::models::EpisodeItem;
use crate::ui::widgets::episode_list::Entry;

/// New's list, sorted and filtered by `prefs`; `has_shows` words its empty
/// state.
pub fn listing(
    items: Vec<(RecencyGroup, EpisodeItem)>,
    prefs: ShowPrefs,
    has_shows: bool,
) -> Listing {
    let groups = group(items);
    // GNOME Podcasts' spacing (`home_episode_list.ui`): 32px above and
    // below, groups 24px apart, each heading 6px above its card.
    let mut entries = Vec::new();
    for (i, (group, items)) in groups.iter().enumerate() {
        entries.push(Entry::Heading {
            title: format::recency_title(*group),
            fold: None,
            top: if i == 0 { 32 } else { 24 },
        });
        entries.extend(Entry::card(items));
    }
    if !entries.is_empty() {
        entries.push(Entry::Space(32));
    }
    Listing {
        entries,
        items: groups.into_iter().flat_map(|(_, items)| items).collect(),
        empty: empty_page(prefs, has_shows),
    }
}

/// Why New is empty: no shows, nothing unplayed, nothing matching, or
/// nothing recent.
fn empty_page(prefs: ShowPrefs, has_shows: bool) -> (String, String) {
    let only_unplayed =
        prefs.played == EpisodeFilter::Unplayed && prefs.downloaded == DownloadFilter::All;
    if !has_shows {
        (
            gettext("No Episodes"),
            gettext("Subscribe to a podcast to see its episodes here"),
        )
    } else if only_unplayed {
        (
            gettext("No Unplayed Episodes"),
            gettext("You are all caught up"),
        )
    } else if prefs.is_filtered() {
        (
            gettext("No Matching Episodes"),
            gettext("No recent episodes match these filters"),
        )
    } else {
        (
            gettext("No Recent Episodes"),
            gettext("Episodes from the last month appear here"),
        )
    }
}

/// Consecutive items of the same recency group, in order.
fn group(items: Vec<(RecencyGroup, EpisodeItem)>) -> Vec<(RecencyGroup, Vec<EpisodeItem>)> {
    let mut groups: Vec<(RecencyGroup, Vec<EpisodeItem>)> = Vec::new();
    for (group, item) in items {
        match groups.last_mut() {
            Some((last, items)) if *last == group => items.push(item),
            _ => groups.push((group, vec![item])),
        }
    }
    groups
}
