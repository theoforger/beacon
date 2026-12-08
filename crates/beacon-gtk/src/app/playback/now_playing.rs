// SPDX-License-Identifier: GPL-3.0-or-later

//! The episode in the player, and what is shown of what it is doing.

use std::time::Duration;

use beacon_core::model::{EpisodeId, ShowId};

use crate::player::PlaybackState;
use crate::ui::models::EpisodeItem;

/// The episode in the player.
#[derive(Debug, Clone)]
pub struct NowPlaying {
    pub id: EpisodeId,
    pub show_id: ShowId,
    pub duration: Option<Duration>,
    pub position: Duration,
    /// The position last written to the store.
    pub saved: Duration,
    /// What the app shows the player doing.
    pub state: PlaybackState,
    /// What the player last said it was doing, which a hold can hide.
    pub reported: PlaybackState,
    /// Whether the player holds all of it: the next one is preloaded only
    /// then, so the two do not compete for the connection.
    pub buffered: bool,
    /// Opened paused at launch to buffer, and not yet played: the player's
    /// buffering shows as paused, and its errors wait until it is played.
    pub held: bool,
    /// The episode last played, put back in the bar at launch, paused
    /// where it was left; the player opens it only when it is played, so
    /// a launch costs no data and an offline one shows no error.
    pub unopened: Option<Box<EpisodeItem>>,
}

impl NowPlaying {
    /// The restored episode, not yet opened in the player.
    pub fn is_unopened(&self) -> bool {
        self.unopened.is_some()
    }

    /// The player found the episode is `duration` long. Whether the store
    /// should keep it: only the first time, for an episode whose length was
    /// not known (`Store::learn_duration`).
    pub fn learn(&mut self, duration: Duration) -> bool {
        self.duration.replace(duration).is_none()
    }

    /// The player says it is `state`: what to show. Buffering at launch is
    /// not playing, so while held it shows as paused.
    pub fn report(&mut self, state: PlaybackState) -> PlaybackState {
        self.reported = state;
        self.held &= state != PlaybackState::Playing;
        self.state = match state {
            PlaybackState::Buffering if self.held => PlaybackState::Paused,
            state => state,
        };
        self.state
    }

    /// The episode is played: end the hold, and return what the hold hid
    /// if it differs from what shows. A player still buffering reports
    /// nothing new when played, so its loading would otherwise not show.
    pub fn release(&mut self) -> Option<PlaybackState> {
        let held = std::mem::take(&mut self.held);
        (held && self.reported != self.state).then(|| {
            self.state = self.reported;
            self.state
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The player's length is kept for an episode whose feed gave none,
    /// once: later estimates only show.
    #[test]
    fn only_a_length_the_feed_lacked_is_kept() {
        let mut now = NowPlaying {
            id: EpisodeId(1),
            show_id: ShowId(1),
            duration: None,
            position: Duration::ZERO,
            saved: Duration::ZERO,
            state: PlaybackState::Playing,
            reported: PlaybackState::Playing,
            buffered: false,
            held: false,
            unopened: None,
        };
        assert!(now.learn(Duration::from_secs(1800)));
        assert!(!now.learn(Duration::from_secs(1801)), "known now");
        assert_eq!(now.duration, Some(Duration::from_secs(1801)));
    }

    #[test]
    fn playing_a_held_episode_shows_it_loading() {
        let mut now = NowPlaying {
            id: EpisodeId(1),
            show_id: ShowId(1),
            duration: None,
            position: Duration::ZERO,
            saved: Duration::ZERO,
            state: PlaybackState::Paused,
            reported: PlaybackState::Paused,
            buffered: false,
            held: true,
            unopened: None,
        };
        // Buffering at launch shows as paused.
        assert_eq!(now.report(PlaybackState::Buffering), PlaybackState::Paused);
        // Played while still buffering: the player says nothing new, so
        // ending the hold shows what it is doing.
        assert_eq!(now.release(), Some(PlaybackState::Buffering));
        assert_eq!(now.state, PlaybackState::Buffering);
        assert_eq!(now.release(), None, "released once");
        assert_eq!(now.report(PlaybackState::Playing), PlaybackState::Playing);

        // Held and done buffering: nothing to show until it plays.
        now.held = true;
        assert_eq!(now.report(PlaybackState::Paused), PlaybackState::Paused);
        assert_eq!(now.release(), None);
    }
}
