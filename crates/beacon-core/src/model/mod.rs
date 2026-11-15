// SPDX-License-Identifier: GPL-3.0-or-later

//! Domain types. `*Info` types hold what a feed says; `Show` and `Episode`
//! add the database identity and the listener's state.

use std::path::PathBuf;
use std::time::Duration;

use chrono::{DateTime, Utc};
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ShowId(pub i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EpisodeId(pub i64);

/// Show metadata as published in the feed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ShowInfo {
    pub title: String,
    pub author: Option<String>,
    pub description: Option<String>,
    pub link: Option<Url>,
    pub image_url: Option<Url>,
    pub category: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Show {
    pub id: ShowId,
    pub feed_url: Url,
    pub info: ShowInfo,
    /// Local copy of `info.image_url`, once cached.
    pub cover_path: Option<PathBuf>,
    pub subscribed_at: DateTime<Utc>,
    pub last_refreshed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Season {
    pub number: u32,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Enclosure {
    pub url: Url,
    pub mime_type: Option<String>,
    pub length: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Chapter {
    pub start: Duration,
    pub title: String,
    pub url: Option<Url>,
    pub image_url: Option<Url>,
}

/// Episode metadata as published in the feed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EpisodeInfo {
    /// Stable identity within the show: the feed's GUID, or a fallback that
    /// survives refreshes (see `services::feeds`).
    pub guid: String,
    pub title: String,
    pub description: Option<String>,
    pub published: Option<DateTime<Utc>>,
    pub duration: Option<Duration>,
    pub enclosure: Option<Enclosure>,
    pub season: Option<Season>,
    pub number: Option<f32>,
    pub image_url: Option<Url>,
    /// Podcasting 2.0 `<podcast:chapters>` JSON, fetched on demand.
    pub chapters_url: Option<Url>,
}

/// What the listener has done with an episode. Never touched by a refresh.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EpisodeState {
    /// False shows the blue dot. Viewing the details sets it; marking an
    /// episode unplayed does not clear it.
    pub seen: bool,
    pub played: bool,
    pub played_at: Option<DateTime<Utc>>,
    pub position: Duration,
    pub favorite: bool,
    pub download_path: Option<PathBuf>,
    pub downloaded_at: Option<DateTime<Utc>>,
}

impl EpisodeState {
    /// New: not yet seen and not played. Shows the blue dot and counts
    /// towards the Shows badges and the New count.
    pub fn is_new(&self) -> bool {
        !self.seen && !self.played
    }

    /// Started but not finished: shows a progress bar.
    pub fn is_partly_played(&self) -> bool {
        !self.played && !self.position.is_zero()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Episode {
    pub id: EpisodeId,
    pub show_id: ShowId,
    pub info: EpisodeInfo,
    pub state: EpisodeState,
    pub added_at: DateTime<Utc>,
}

/// A change made to several episodes at once, from selection mode: each
/// sets a state to the value given, whatever each episode had.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EpisodeChange {
    Queued(bool),
    Favorite(bool),
    Played(bool),
}

impl EpisodeChange {
    /// What choosing each of selection mode's toggles does to `states`
    /// (whether each is queued, and its state): set a state when any lacks
    /// it, clear it when all have it, as a single episode's toggle would.
    pub fn offered<'a>(
        states: impl IntoIterator<Item = (bool, &'a EpisodeState)> + Clone,
    ) -> [EpisodeChange; 3] {
        let all = |has: fn(bool, &EpisodeState) -> bool| {
            states
                .clone()
                .into_iter()
                .all(|(queued, state)| has(queued, state))
        };
        [
            EpisodeChange::Queued(!all(|queued, _| queued)),
            EpisodeChange::Favorite(!all(|_, s| s.favorite)),
            EpisodeChange::Played(!all(|_, s| s.played)),
        ]
    }
}

/// One episode as parsed from a feed, with its inline chapters.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ParsedEpisode {
    pub info: EpisodeInfo,
    pub chapters: Vec<Chapter>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ParsedFeed {
    pub show: ShowInfo,
    pub episodes: Vec<ParsedEpisode>,
}

/// Which episodes a list shows, by played state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EpisodeFilter {
    #[default]
    All,
    Played,
    Unplayed,
}

impl EpisodeFilter {
    /// The filter as a stored value: "all", "played", "unplayed".
    pub fn key(self) -> &'static str {
        match self {
            EpisodeFilter::All => "all",
            EpisodeFilter::Played => "played",
            EpisodeFilter::Unplayed => "unplayed",
        }
    }

    /// The filter a stored value names; All for anything unknown.
    pub fn from_key(key: &str) -> Self {
        match key {
            "played" => EpisodeFilter::Played,
            "unplayed" => EpisodeFilter::Unplayed,
            _ => EpisodeFilter::All,
        }
    }

    pub fn accepts(self, episode: &Episode) -> bool {
        match self {
            EpisodeFilter::All => true,
            EpisodeFilter::Played => episode.state.played,
            EpisodeFilter::Unplayed => !episode.state.played,
        }
    }
}

/// Which episodes a list shows, by download state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DownloadFilter {
    #[default]
    All,
    Downloaded,
    NotDownloaded,
}

impl DownloadFilter {
    /// The filter as a stored value: "all", "downloaded", "not-downloaded".
    pub fn key(self) -> &'static str {
        match self {
            DownloadFilter::All => "all",
            DownloadFilter::Downloaded => "downloaded",
            DownloadFilter::NotDownloaded => "not-downloaded",
        }
    }

    /// The filter a stored value names; All for anything unknown.
    pub fn from_key(key: &str) -> Self {
        match key {
            "downloaded" => DownloadFilter::Downloaded,
            "not-downloaded" => DownloadFilter::NotDownloaded,
            _ => DownloadFilter::All,
        }
    }

    pub fn accepts(self, episode: &Episode) -> bool {
        let downloaded = episode.state.download_path.is_some();
        match self {
            DownloadFilter::All => true,
            DownloadFilter::Downloaded => downloaded,
            DownloadFilter::NotDownloaded => !downloaded,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    #[default]
    NewestFirst,
    OldestFirst,
}

impl SortOrder {
    /// The order as a stored value: "newest", "oldest".
    pub fn key(self) -> &'static str {
        match self {
            SortOrder::NewestFirst => "newest",
            SortOrder::OldestFirst => "oldest",
        }
    }

    /// The order a stored value names; Newest First for anything unknown.
    pub fn from_key(key: &str) -> Self {
        match key {
            "oldest" => SortOrder::OldestFirst,
            _ => SortOrder::NewestFirst,
        }
    }
}

/// How a podcast page lists its episodes, remembered per show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShowPrefs {
    pub order: SortOrder,
    pub played: EpisodeFilter,
    pub downloaded: DownloadFilter,
}

impl ShowPrefs {
    pub fn accepts(&self, episode: &Episode) -> bool {
        self.played.accepts(episode) && self.downloaded.accepts(episode)
    }

    /// Whether any filter hides episodes.
    pub fn is_filtered(&self) -> bool {
        self.played != EpisodeFilter::All || self.downloaded != DownloadFilter::All
    }
}

/// The numbers beside the sidebar items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LibraryCounts {
    /// Shows with at least one new episode.
    pub shows_with_new: u32,
    pub new_episodes: u32,
    pub queue: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_toggles_set_unless_every_episode_has_the_state() {
        let played = EpisodeState {
            played: true,
            favorite: true,
            ..Default::default()
        };
        let fresh = EpisodeState::default();
        assert_eq!(
            EpisodeChange::offered([(true, &played), (false, &fresh)]),
            [
                EpisodeChange::Queued(true),
                EpisodeChange::Favorite(true),
                EpisodeChange::Played(true),
            ]
        );
        assert_eq!(
            EpisodeChange::offered([(true, &played), (true, &played)]),
            [
                EpisodeChange::Queued(false),
                EpisodeChange::Favorite(false),
                EpisodeChange::Played(false),
            ]
        );
    }
}
