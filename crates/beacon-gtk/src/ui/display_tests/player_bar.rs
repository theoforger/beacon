// SPDX-License-Identifier: GPL-3.0-or-later

//! The player bar's seek bar, times and the slim bar's progress, as the
//! player's reports arrive.

use std::time::Duration;

use beacon_core::model::EpisodeId;
use gtk::prelude::*;

use super::{run_until, window};
use crate::player::PlaybackState;
use crate::ui::player_bar::{NowPlayingCard, PlayerBar, PlayerBarInput};

fn card(id: i64, duration: Option<Duration>) -> PlayerBarInput {
    PlayerBarInput::Episode(Some(Box::new(NowPlayingCard {
        id: EpisodeId(id),
        title: format!("Episode {id}"),
        show_title: "Paper Trails".into(),
        cover: None,
        duration,
    })))
}

fn wait(ms: u64) {
    let until = std::time::Instant::now() + Duration::from_millis(ms);
    run_until(|| std::time::Instant::now() > until);
}

/// A length the feed did not give, reported by the player while paused,
/// shows at once: the seek bar spans it and the time left counts it.
pub(super) fn a_length_arriving_while_paused_shows() {
    let bar = PlayerBar::default();
    let window = window(&bar);
    bar.send(card(1, None));
    bar.send(PlayerBarInput::State(PlaybackState::Paused));
    bar.send(PlayerBarInput::Position(Duration::from_secs(60)));
    bar.send(PlayerBarInput::Duration(Duration::from_secs(3600)));
    wait(100);
    let widgets = bar.widgets();
    assert_eq!(widgets.seek.adjustment().upper(), 3600.0);
    assert_eq!(widgets.seek.value(), 60.0);
    assert!(
        widgets.remaining.label().contains("59:00"),
        "{}",
        widgets.remaining.label()
    );
    window.destroy();
}

/// The slim bar's progress starts empty for each episode, its length
/// known or not.
pub(super) fn the_slim_bar_starts_each_episode_empty() {
    let bar = PlayerBar::default();
    bar.set_sheet(true);
    let window = window(bar.widgets().mini());
    bar.send(card(1, Some(Duration::from_secs(100))));
    bar.send(PlayerBarInput::Position(Duration::from_secs(50)));
    assert_eq!(bar.widgets().mini.progress.fraction(), 0.5);
    bar.send(card(2, None));
    assert_eq!(bar.widgets().mini.progress.fraction(), 0.0);
    window.destroy();
}
