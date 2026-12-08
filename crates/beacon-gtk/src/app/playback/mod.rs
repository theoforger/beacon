// SPDX-License-Identifier: GPL-3.0-or-later

//! Playing episodes: starting, pausing and resuming them, saving where
//! playback got to, and the volume and speed remembered in settings. The
//! player's events (`events.rs`), the last episode put back at launch
//! (`restore.rs`) and what is fetched ahead (`prefetch.rs`) have their own
//! files.

mod events;
mod now_playing;
mod prefetch;
mod restore;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use beacon_core::PlaybackError;
use beacon_core::model::{Episode, EpisodeId};
use beacon_core::playback;
use beacon_core::services::library::Library;
use gtk::{gio, glib, prelude::*};

pub use self::now_playing::NowPlaying;
pub(super) use self::prefetch::watch_network;

use super::library::Parts;
use super::sender::AppSender;
use super::{App, AppCommand, AppMsg, toast};
use crate::player::mpris::Track;
use crate::player::{PlaybackState, Player};
use crate::ui::details_pane::DetailsPaneInput;
use crate::ui::errors;
use crate::ui::models::EpisodeItem;
use crate::ui::player_bar::{NowPlayingCard, PlayerBarInput};

/// Where playback last got to, shared with the window's close handler so it
/// is saved even when the window closes mid-episode.
pub type LastPosition = Rc<Cell<Option<(EpisodeId, Duration)>>>;

/// Start the player, its events going to the app, with the volume and speed
/// last chosen. Without an audio system, playback is unavailable and says so
/// when tried.
pub(super) fn start_player(
    settings: &gio::Settings,
    sender: &AppSender,
) -> Result<Rc<Player>, PlaybackError> {
    let input = sender.clone();
    let buffers = glib::user_cache_dir().join("beacon").join("buffer");
    let player = Player::new(&glib::MainContext::default(), &buffers, move |event| {
        input.input(AppMsg::Player(event));
    })?;
    player.set_volume(settings.double("volume"));
    player.set_rate(playback::nearest_rate(settings.double("playback-rate")));
    Ok(Rc::new(player))
}

/// Write where playback got to, when the window closes. The window is going
/// away, so this one write happens on the main thread.
pub(super) fn save_on_close(library: Option<&Arc<Library>>, last: &LastPosition) {
    let (Some(library), Some((id, position))) = (library, last.get()) else {
        return;
    };
    if let Err(err) = library.with_store(|store| store.set_position(id, position)) {
        tracing::warn!("could not save where playback got to: {err}");
    }
}

/// The address to play an episode from: its download if it has one, or its
/// enclosure, if that is on the web. The player opens whatever address it
/// is given, files and devices included, and a feed could name any; feeds
/// are read without such addresses now, but a library may hold one from
/// before.
fn source(episode: &Episode) -> Option<String> {
    if let Some(path) = &episode.state.download_path
        && path.exists()
    {
        return glib::filename_to_uri(path, None).ok().map(String::from);
    }
    episode
        .info
        .enclosure
        .as_ref()
        .filter(|e| beacon_core::services::is_web_url(&e.url))
        .map(|e| e.url.to_string())
}

impl App {
    pub(super) fn playing_id(&self) -> Option<EpisodeId> {
        self.now_playing.as_ref().map(|now| now.id)
    }

    /// The row's Play button: start this episode where it was left, or
    /// pause or resume it if it is the one playing.
    pub(super) fn play_episode(&mut self, item: &EpisodeItem) {
        self.play_episode_from(item, None);
    }

    /// Play `item` from `start` (a chapter), or from where it was left; if
    /// it is the one playing, seek there, or without `start` pause or
    /// resume it.
    pub(super) fn play_episode_from(&mut self, item: &EpisodeItem, start: Option<Duration>) {
        let episode = &item.episode;
        let Some(player) = self.player.clone() else {
            let err = self
                .player_error
                .clone()
                .unwrap_or(PlaybackError::Unavailable(String::new()));
            toast(&self.widgets.toasts, &errors::playback(&err));
            return;
        };
        // The restored episode opens where it was left, or was moved to.
        let unopened = self
            .now_playing
            .as_ref()
            .filter(|now| now.id == episode.id && now.is_unopened())
            .map(|now| now.position);
        let start = start.or(unopened);
        if let Some(state) = self
            .now_playing
            .as_ref()
            .filter(|now| now.id == episode.id && !now.is_unopened())
            .map(|now| now.state)
        {
            self.release_hold();
            let playing = matches!(state, PlaybackState::Playing | PlaybackState::Buffering);
            if let Some(start) = start {
                self.seek(start);
                if !playing {
                    player.play();
                }
                return;
            }
            match state {
                PlaybackState::Playing | PlaybackState::Buffering => player.pause(),
                PlaybackState::Paused | PlaybackState::Stopped => player.play(),
            }
            return;
        }
        let Some(uri) = source(episode) else {
            toast(
                &self.widgets.toasts,
                &errors::playback(&PlaybackError::NoAudio),
            );
            return;
        };
        let duration = episode.info.duration;
        let start = start.unwrap_or_else(|| playback::resume_position(&episode.state, duration));
        player.load(&uri, start);
        // The episode it replaces keeps where it got to.
        self.save_position(Parts::PROGRESS);
        self.show_in_player(item, start, PlaybackState::Buffering, None);
        self.after = Some(episode.id);
        if let Err(err) = self.settings.set_int64("last-episode", episode.id.0) {
            tracing::warn!("could not remember the last episode: {err}");
        }
        // Playing takes an episode off the queue: the queue is what comes
        // next, as in a music app. It also clears the blue dot, as viewing
        // its details does (the mockup's `playEp`).
        let id = episode.id;
        self.job(Parts::EPISODE, false, move |store| {
            store.dequeue(id)?;
            store.mark_seen(id)
        });
    }

    /// Put `item` in the player bar, the desktop's media controls and the
    /// rows, at `position`.
    fn show_in_player(
        &mut self,
        item: &EpisodeItem,
        position: Duration,
        state: PlaybackState,
        unopened: Option<Box<EpisodeItem>>,
    ) {
        let episode = &item.episode;
        let duration = episode.info.duration;
        self.now_playing = Some(NowPlaying {
            id: episode.id,
            show_id: episode.show_id,
            duration,
            position,
            saved: position,
            state,
            reported: state,
            buffered: false,
            held: false,
            unopened,
        });
        self.last_position.set(Some((episode.id, position)));
        self.bar
            .send(PlayerBarInput::Episode(Some(Box::new(NowPlayingCard {
                id: episode.id,
                title: episode.info.title.clone(),
                show_title: item.show_title.clone(),
                cover: item.cover.clone(),
                duration,
            }))));
        self.bar.send(PlayerBarInput::Position(position));
        if let Some(duration) = duration {
            self.bar.send(PlayerBarInput::Duration(duration));
        }
        self.media.set_track(Some(Track {
            id: episode.id,
            title: episode.info.title.clone(),
            show: item.show_title.clone(),
            cover: item.cover.clone(),
            duration,
        }));
        self.media.set_position(position);
        // The narrow layout's slim bar now opens the player.
        self.sheet.set_can_open(true);
        self.fetch_episode_cover(episode.id);
        self.load_chapters(episode.id);
    }

    /// The episode in the player, what the player is doing, and where it is.
    pub(super) fn playback_state(&self) -> Option<(EpisodeId, PlaybackState, Duration)> {
        self.now_playing
            .as_ref()
            .map(|now| (now.id, now.state, now.position))
    }

    /// Everything the details pane loads for an episode beyond what its row
    /// knows: its own cover and its chapters, and where playback is.
    pub(super) fn load_details(&self, id: EpisodeId) {
        self.fetch_episode_cover(id);
        self.details
            .send(DetailsPaneInput::Playback(self.playback_state()));
        self.load_chapters(id);
    }

    /// Load an episode's chapters, for the details pane and, if it is the
    /// one playing, the player bar.
    pub(super) fn load_chapters(&self, id: EpisodeId) {
        if let Some(library) = self.library.clone() {
            self.sender.spawn(async move {
                let chapters = library.chapters(id).await.unwrap_or_else(|err| {
                    tracing::warn!("could not load the chapters of {id:?}: {err}");
                    Vec::new()
                });
                AppCommand::Chapters(id, chapters)
            });
        }
    }

    /// Fetch the episode's own cover for the player bar and the details
    /// pane; the show's stands in until it comes, or if it never does.
    pub(super) fn fetch_episode_cover(&self, id: EpisodeId) {
        if let Some(library) = self.library.clone() {
            self.sender.spawn(async move {
                AppCommand::EpisodeCover(id, library.episode_cover(id).await.ok().flatten())
            });
        }
    }

    /// Remember a playback setting (`volume`, `playback-rate`) for next
    /// time.
    pub(super) fn remember(&self, key: &str, value: f64) {
        if let Err(err) = self.settings.set_double(key, value) {
            tracing::warn!("could not remember {key}: {err}");
        }
    }
}

#[cfg(test)]
mod tests {
    use beacon_core::model::Enclosure;

    use super::*;
    use crate::ui::episode_actions::item;

    #[test]
    fn only_a_web_enclosure_is_played() {
        let mut episode = item().episode;
        let enclosure = |url: &str| {
            Some(Enclosure {
                url: url.parse().unwrap(),
                mime_type: None,
                length: None,
            })
        };
        episode.info.enclosure = enclosure("https://example.com/1.mp3");
        assert_eq!(
            source(&episode).as_deref(),
            Some("https://example.com/1.mp3")
        );
        for other in ["file:///etc/passwd", "v4l2:///dev/video0"] {
            episode.info.enclosure = enclosure(other);
            assert_eq!(source(&episode), None, "{other}");
        }
    }
}
