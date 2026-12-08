// SPDX-License-Identifier: GPL-3.0-or-later

//! Fetching ahead: the next episode is preloaded once the playing one is
//! held whole, only on a connection that is not metered, and following the
//! connection as it changes.

use beacon_core::model::Episode;
use gtk::{gio, prelude::*};

use super::super::sender::AppSender;
use super::super::{App, AppMsg};
use super::{NowPlaying, source};

/// Whether streaming ahead of time is wanted: on a connection that is up
/// and not metered, where it would spend data on what may not be played.
pub(super) fn may_prefetch() -> bool {
    let monitor = gio::NetworkMonitor::default();
    monitor.is_network_available() && !monitor.is_network_metered()
}

/// Tell the app when the connection changes, so what is fetched ahead
/// follows whether it is metered.
pub(in crate::app) fn watch_network(sender: &AppSender) {
    let monitor = gio::NetworkMonitor::default();
    let input = sender.clone();
    monitor.connect_network_metered_notify(move |_| input.input(AppMsg::NetworkChanged));
    let input = sender.clone();
    monitor.connect_network_changed(move |_, _| input.input(AppMsg::NetworkChanged));
}

/// What to preload, given the episode playing and the one after it:
/// `Some(None)` lets go of what is preloaded, `None` leaves it as it is.
/// While nothing plays, an episode has just ended and the next one is about
/// to start from what was preloaded for it.
fn preload_choice(
    now: Option<&NowPlaying>,
    next: Option<&Episode>,
    may: bool,
) -> Option<Option<String>> {
    let now = now?;
    Some(
        next.filter(|next| now.buffered && may && next.id != now.id)
            .and_then(source),
    )
}

impl App {
    /// Open the episode that plays next in the background, once the playing
    /// one has finished buffering, so it starts at once. Not on a metered
    /// connection, where it would spend data on an episode that may never
    /// be played.
    pub(in crate::app) fn preload_next(&self) {
        let Some(player) = &self.player else {
            return;
        };
        let may = may_prefetch();
        let choice = preload_choice(self.now_playing.as_ref(), self.up_next.as_ref(), may);
        tracing::debug!(may, choice = ?choice, "preload");
        if let Some(uri) = choice {
            player.preload(uri.as_deref());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use beacon_core::model::{Enclosure, EpisodeId, ShowId};

    use super::*;
    use crate::player::PlaybackState;
    use crate::ui::episode_actions::item;

    fn now_playing() -> NowPlaying {
        NowPlaying {
            id: EpisodeId(1),
            show_id: ShowId(1),
            duration: None,
            position: Duration::ZERO,
            saved: Duration::ZERO,
            state: PlaybackState::Playing,
            reported: PlaybackState::Playing,
            buffered: true,
            held: false,
            unopened: None,
        }
    }

    /// The next episode is preloaded once the playing one is held whole,
    /// and stays preloaded between the playing one's end and the next one
    /// starting, when nothing plays (auto-continue).
    #[test]
    fn the_preload_waits_for_the_next_episode_to_start() {
        let mut next = item().episode;
        next.id = EpisodeId(2);
        next.info.enclosure = Some(Enclosure {
            url: "https://example.com/2.mp3".parse().unwrap(),
            mime_type: None,
            length: None,
        });
        let url = Some("https://example.com/2.mp3".to_owned());
        let mut now = now_playing();
        assert_eq!(preload_choice(Some(&now), Some(&next), true), Some(url));
        assert_eq!(
            preload_choice(Some(&now), Some(&next), false),
            Some(None),
            "metered"
        );
        now.buffered = false;
        assert_eq!(preload_choice(Some(&now), Some(&next), true), Some(None));
        // The playing one ended: what was preloaded is what plays next.
        assert_eq!(preload_choice(None, Some(&next), true), None);
        assert_eq!(preload_choice(None, None, true), None);
    }
}
