// SPDX-License-Identifier: GPL-3.0-or-later

//! What the player reports: where it is, how long the episode is, what it
//! is doing, how much it holds, that the episode ended, or that it failed.

use beacon_core::playback;

use super::super::library::Parts;
use super::super::{App, toast};
use crate::player::{PlaybackState, PlayerEvent};
use crate::ui::details_pane::DetailsPaneInput;
use crate::ui::errors;
use crate::ui::player_bar::PlayerBarInput;
use crate::ui::widgets::episode_row;

impl App {
    pub(in crate::app) fn player_event(&mut self, event: PlayerEvent) {
        match event {
            PlayerEvent::Position(position) => {
                let Some(now) = &mut self.now_playing else {
                    return;
                };
                now.position = position;
                let due = playback::should_save(now.saved, position);
                self.last_position.set(Some((now.id, position)));
                self.bar.send(PlayerBarInput::Position(position));
                self.media.set_position(position);
                self.details
                    .send(DetailsPaneInput::Playback(self.playback_state()));
                if due {
                    self.save_position(Parts::NONE);
                }
                self.check_sleep_timer();
            }
            PlayerEvent::Duration(duration) => {
                if let Some(now) = &mut self.now_playing {
                    let id = now.id;
                    let unknown = now.learn(duration);
                    self.media
                        .update_track(id, |track| track.duration = Some(duration));
                    if unknown {
                        // Its rows show the length, and a progress bar.
                        self.job(Parts::PROGRESS, false, move |store| {
                            store.learn_duration(id, duration)
                        });
                    }
                }
                self.bar.send(PlayerBarInput::Duration(duration));
            }
            PlayerEvent::State(state) => {
                let Some(now) = &mut self.now_playing else {
                    return;
                };
                let state = now.report(state);
                self.show_state(state);
                if matches!(state, PlaybackState::Paused | PlaybackState::Stopped) {
                    // Progress bars show where it stopped.
                    self.save_position(Parts::PROGRESS);
                    self.schedule_sync(super::super::sync::AFTER_PAUSE);
                }
            }
            PlayerEvent::Buffered(share) => {
                let Some(now) = &mut self.now_playing else {
                    return;
                };
                self.bar.send(PlayerBarInput::Buffered(share));
                if share >= 0.999 && !now.buffered {
                    now.buffered = true;
                    self.preload_next();
                }
            }
            PlayerEvent::Finished => {
                let Some(now) = self.now_playing.take() else {
                    return;
                };
                self.last_position.set(None);
                episode_row::show_playing(None);
                self.bar.send(PlayerBarInput::State(PlaybackState::Stopped));
                self.media.set_state(PlaybackState::Stopped);
                self.media.set_track(None);
                self.details.send(DetailsPaneInput::Playback(None));
                // "End of Episode" stops here; otherwise the queue, then the
                // rest of the list, carries on (as the mockup's `advance`).
                let carry_on = !self.sleeps_at_end();
                self.end_sleep_timer();
                if !carry_on {
                    self.clear_player();
                }
                let Some(when) = self.now() else {
                    return;
                };
                self.job(Parts::EPISODE, false, move |store| {
                    store.finish(now.id, when)
                });
                if carry_on {
                    self.play_next(Some(now.id));
                }
            }
            PlayerEvent::Error(err) => {
                tracing::warn!("{err}");
                // Buffering at launch failed; Play tries again, and says so.
                if self.now_playing.as_ref().is_some_and(|now| now.held) {
                    return;
                }
                toast(&self.widgets.toasts, &errors::playback(&err));
            }
        }
    }

    /// Nothing plays and nothing follows: the bar and the narrow layout's
    /// slim bar say so, its sheet closes, and what was preloaded goes.
    pub(in crate::app) fn clear_player(&self) {
        self.bar.send(PlayerBarInput::Episode(None));
        self.sheet.set_open(false);
        self.sheet.set_can_open(false);
        if let Some(player) = &self.player {
            player.preload(None);
        }
    }

    /// Show the playing episode as `state` in its row, the player bar, the
    /// desktop's media controls and the details pane.
    pub(super) fn show_state(&self, state: PlaybackState) {
        let Some(now) = &self.now_playing else {
            return;
        };
        episode_row::show_playing(Some((now.id, state)));
        self.bar.send(PlayerBarInput::State(state));
        self.media.set_state(state);
        self.details
            .send(DetailsPaneInput::Playback(self.playback_state()));
    }

    /// Write the playing episode's position in the background, reloading
    /// `parts` after.
    pub(super) fn save_position(&mut self, parts: Parts) {
        let Some(now) = &mut self.now_playing else {
            return;
        };
        now.saved = now.position;
        let (id, position) = (now.id, now.position);
        self.job(parts, false, move |store| store.set_position(id, position));
    }
}
