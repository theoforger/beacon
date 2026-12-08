// SPDX-License-Identifier: GPL-3.0-or-later

//! The episode last played, back in the bar at launch, paused where it
//! was left, and held: buffering in the background shows as paused until
//! it is played.

use std::time::Duration;

use beacon_core::model::Episode;
use beacon_core::playback;

use super::super::{App, AppCommand, loaders};
use super::prefetch::may_prefetch;
use super::{NowPlaying, source};
use crate::player::PlaybackState;
use crate::ui::models::EpisodeItem;
use crate::ui::player_bar::PlayerBarInput;
use crate::ui::widgets::episode_row;

/// Where the episode last played comes back in the bar at launch: where it
/// was left. Not if it was played to the end (played, back at the start),
/// or has no audio.
fn restored_position(episode: &Episode) -> Option<Duration> {
    let finished = episode.state.played && episode.state.position.is_zero();
    if finished || source(episode).is_none() {
        return None;
    }
    Some(playback::resume_position(
        &episode.state,
        episode.info.duration,
    ))
}

impl App {
    /// Read back the episode last played, to put it in the bar at launch.
    pub(in crate::app) fn restore_last_episode(&self) {
        let (Some(library), Some(id)) = (self.library.clone(), self.after) else {
            return;
        };
        self.sender.spawn_blocking(move || {
            let item = library
                .with_store(|store| loaders::episode_item(store, id))
                .unwrap_or_else(|err| {
                    tracing::warn!("could not read the last episode played: {err}");
                    None
                });
            AppCommand::Restore(item.map(Box::new))
        });
    }

    /// The episode last played, back in the bar, paused where it was left,
    /// unless something already plays or it was played to the end.
    pub(in crate::app) fn restore(&mut self, item: EpisodeItem) {
        let Some(position) =
            restored_position(&item.episode).filter(|_| self.now_playing.is_none())
        else {
            return;
        };
        let unopened = Some(Box::new(item.clone()));
        self.show_in_player(&item, position, PlaybackState::Paused, unopened);
        let id = item.episode.id;
        episode_row::show_playing(Some((id, PlaybackState::Paused)));
        self.bar.send(PlayerBarInput::State(PlaybackState::Paused));
        self.media.set_state(PlaybackState::Paused);
        self.buffer_restored();
    }

    /// Start buffering the restored episode, paused where it was left, so
    /// Play starts it at once: straight away if it is downloaded, else
    /// once the connection is not metered.
    pub(in crate::app) fn buffer_restored(&mut self) {
        let (Some(player), Some(now)) = (&self.player, &mut self.now_playing) else {
            return;
        };
        let Some(uri) = now.unopened.as_ref().and_then(|item| source(&item.episode)) else {
            return;
        };
        if !uri.starts_with("file:") && !may_prefetch() {
            return;
        }
        tracing::debug!(uri, "buffering the restored episode");
        player.open_paused(&uri, now.position);
        now.unopened = None;
        now.held = true;
    }

    /// The player is asked to play: what it does now is shown as it is.
    /// Call it before asking the player to play, having read the state.
    pub(in crate::app) fn release_hold(&mut self) {
        if let Some(state) = self.now_playing.as_mut().and_then(NowPlaying::release) {
            self.show_state(state);
        }
    }

    /// Play the restored episode, if that is what the bar holds. Whether it
    /// did.
    pub(in crate::app) fn open_unopened(&mut self) -> bool {
        let Some(item) = self
            .now_playing
            .as_ref()
            .and_then(|now| now.unopened.clone())
        else {
            return false;
        };
        self.play_episode(&item);
        true
    }
}

#[cfg(test)]
mod tests {
    use beacon_core::model::Enclosure;

    use super::*;
    use crate::ui::episode_actions::item;

    #[test]
    fn the_last_episode_comes_back_where_it_was_left() {
        let mut episode = item().episode;
        episode.info.duration = Some(Duration::from_secs(3000));
        episode.state.position = Duration::from_secs(754);
        episode.info.enclosure = Some(Enclosure {
            url: "https://example.com/1.mp3".parse().unwrap(),
            mime_type: None,
            length: None,
        });
        assert_eq!(restored_position(&episode), Some(Duration::from_secs(754)));
        episode.state.played = true;
        assert_eq!(
            restored_position(&episode),
            Some(Duration::from_secs(754)),
            "heard again"
        );
        episode.state.position = Duration::ZERO;
        assert_eq!(restored_position(&episode), None, "played to the end");
        episode.state.played = false;
        episode.info.enclosure = None;
        assert_eq!(restored_position(&episode), None, "nothing to play");
    }
}
