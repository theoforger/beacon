// SPDX-License-Identifier: GPL-3.0-or-later

//! The Favorites and Downloaded sections, as the mockup lays them out: one
//! card of episodes under a heading that counts them ("4 Favorites"; "3
//! Episodes • 2 h 5 min" for downloads), newest first, or a status page
//! when there are none.

use std::time::Duration;

use gettextrs::{gettext, ngettext};

use super::list::Listing;
use crate::navigation::Location;
use crate::ui::format;
use crate::ui::models::EpisodeItem;
use crate::ui::widgets::episode_list::Entry;

/// `section`'s list (Favorites or Downloaded).
pub fn listing(section: Location, items: Vec<EpisodeItem>) -> Listing {
    Listing {
        entries: entries(section, &items),
        items,
        empty: empty_page(section),
    }
}

/// The mockup's empty states.
fn empty_page(section: Location) -> (String, String) {
    match section {
        Location::Downloaded => (
            gettext("No Downloads"),
            gettext("Download an episode to listen offline"),
        ),
        _ => (
            gettext("No Favorites"),
            gettext("Mark an episode as a favorite to find it here"),
        ),
    }
}

/// One card under its counting heading, with New's spacing.
pub(super) fn entries(section: Location, items: &[EpisodeItem]) -> Vec<Entry> {
    if items.is_empty() {
        return Vec::new();
    }
    let count = items.len();
    let title = match section {
        Location::Downloaded => {
            let total: Duration = items.iter().filter_map(|i| i.episode.info.duration).sum();
            format::episodes_and_length(count, total)
        }
        _ => ngettext("{n} Favorite", "{n} Favorites", count as u32)
            .replace("{n}", &count.to_string()),
    };
    let mut entries = vec![Entry::Heading {
        title,
        fold: None,
        top: 32,
    }];
    entries.extend(Entry::card(items));
    entries.push(Entry::Space(32));
    entries
}

#[cfg(test)]
mod tests {
    use beacon_core::model::EpisodeId;

    use super::*;
    use crate::ui::episode_actions::item;

    fn heading(section: Location, minutes: &[u64]) -> Option<String> {
        let items: Vec<_> = minutes
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let mut item = item();
                item.episode.id = EpisodeId(i as i64 + 1);
                item.episode.info.duration = Some(Duration::from_secs(m * 60));
                item
            })
            .collect();
        entries(section, &items).into_iter().find_map(|e| match e {
            Entry::Heading { title, .. } => Some(title),
            _ => None,
        })
    }

    #[test]
    fn headings_count_as_the_mockup_does() {
        assert_eq!(
            heading(Location::Favorites, &[10]),
            Some("1 Favorite".into())
        );
        assert_eq!(
            heading(Location::Favorites, &[10, 20]),
            Some("2 Favorites".into())
        );
        assert_eq!(
            heading(Location::Downloaded, &[45, 80]),
            Some("2 Episodes • 2 h 5 min".into())
        );
        assert_eq!(heading(Location::Downloaded, &[]), None);
    }
}
