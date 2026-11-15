// SPDX-License-Identifier: GPL-3.0-or-later

//! View models: what the library views show. The window builds them from
//! the store (`app/loaders`); the views render them and send `RowAction`s
//! back, and never read the store.

use std::path::PathBuf;

use beacon_core::browse;
use beacon_core::model::{Episode, EpisodeId, Season, Show, ShowId, ShowPrefs};

use crate::navigation::Location;

/// One episode as a row shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct EpisodeItem {
    pub episode: Episode,
    pub show_title: String,
    pub cover: Option<PathBuf>,
    pub in_queue: bool,
}

/// What a row's menu, or activating a row, asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowAction {
    /// Play the episode from where it was left, or pause or resume it.
    Play,
    ShowDetails,
    ToggleQueue,
    /// Download, Cancel Download or Delete Download, as the episode is.
    ToggleDownload,
    ToggleFavorite,
    TogglePlayed,
    /// Start the episode from the beginning next time, leaving whether it
    /// is played alone.
    ResetProgress,
    /// Move Up and Move Down, on a queued row of the Queue view.
    MoveUp,
    MoveDown,
    /// The queued episode given was dragged onto this row: it takes this
    /// row's place.
    MoveHere(EpisodeId),
}

/// A tile on the Shows grid.
#[derive(Debug, Clone, PartialEq)]
pub struct ShowCard {
    pub id: ShowId,
    pub title: String,
    pub author: Option<String>,
    pub cover: Option<PathBuf>,
    pub new_count: u32,
}

/// One season on a podcast page.
#[derive(Debug, Clone)]
pub struct SeasonItems {
    pub season: Option<Season>,
    pub episodes: Vec<EpisodeItem>,
}

/// Everything a podcast page shows.
#[derive(Debug, Clone)]
pub struct ShowPageData {
    pub show: Show,
    pub prefs: ShowPrefs,
    /// `Some` when the feed has season tags.
    pub seasons: Option<Vec<SeasonItems>>,
    /// The filtered, sorted episodes when there are no seasons.
    pub episodes: Vec<EpisodeItem>,
    /// Every episode is played, whatever the filter shows: the page offers
    /// Mark All as Unplayed instead of Mark All as Played.
    pub all_played: bool,
    /// What Download All Episodes downloads: every episode with audio not
    /// yet downloaded, whatever the filter shows, newest first.
    pub to_download: Vec<EpisodeId>,
    /// The page's search the episodes are narrowed to.
    pub query: Option<String>,
}

/// A page's episodes in seasons when the feed tags them, or else sorted.
pub(crate) fn arrange(
    mut episodes: Vec<Episode>,
    prefs: ShowPrefs,
    item: impl Fn(Episode) -> EpisodeItem,
) -> (Option<Vec<SeasonItems>>, Vec<EpisodeItem>) {
    let seasons = browse::group_by_season(episodes.clone(), prefs.order).map(|groups| {
        groups
            .into_iter()
            .map(|group| SeasonItems {
                season: group.season,
                episodes: group.episodes.into_iter().map(&item).collect(),
            })
            .collect()
    });
    if seasons.is_some() {
        return (seasons, Vec::new());
    }
    browse::sort_episodes(&mut episodes, prefs.order);
    (None, episodes.into_iter().map(item).collect())
}

/// Everything the Queue view shows.
#[derive(Debug, Clone, Default)]
pub struct QueueData {
    pub now_playing: Option<EpisodeItem>,
    pub queued: Vec<EpisodeItem>,
    /// The first of the source list's rest, at most `FROM_SOURCE_SHOWN`.
    pub from_source: Vec<EpisodeItem>,
    /// The source list's name, for "Next from …".
    pub source_name: Option<String>,
    /// What plays after the playing episode (Next Episode, auto-continue),
    /// which the player preloads.
    pub next: Option<EpisodeItem>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchResults {
    /// What was searched for, as typed.
    pub query: String,
    /// The section searched.
    pub section: Location,
    pub shows: Vec<ShowCard>,
    pub episodes: Vec<EpisodeItem>,
}

impl Default for SearchResults {
    fn default() -> Self {
        Self::new("", Location::Shows)
    }
}

impl SearchResults {
    pub fn new(query: &str, section: Location) -> Self {
        Self {
            query: query.to_owned(),
            section,
            shows: Vec::new(),
            episodes: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.shows.is_empty() && self.episodes.is_empty()
    }
}
