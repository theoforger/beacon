// SPDX-License-Identifier: GPL-3.0-or-later

//! What the player bar asks for: play and pause, the skips and seeking,
//! speed and volume, the sleep timer and its fade, Next Episode, and opening
//! the playing episode's details.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use beacon_core::model::EpisodeId;
use beacon_core::playback::{self, SleepTimer};
use gtk::gio::prelude::*;

use super::fade::Fades;
use super::library::Parts;
use super::loaders;
use super::{App, AppCommand, AppMsg};
use crate::player::PlaybackState;
use crate::ui::details_pane::{DetailsPaneInput, DetailsPaneOutput};
use crate::ui::models::EpisodeItem;
use crate::ui::player_bar::{PlayerBarInput, PlayerBarOutput};

/// How often the fade lowers the volume.
const FADE_STEP: Duration = Duration::from_millis(100);

/// What to do with the episode Next, or an episode's end, found to play.
#[derive(Debug, PartialEq, Eq)]
enum NextStep {
    Play,
    /// It is already the one in the player: play it, never pause it.
    Resume,
    /// Nothing follows, and something still plays: leave it.
    Nothing,
    /// The episode ended and nothing follows: the player is empty.
    Clear,
    /// Found for an episode no longer the current one, as a second quick
    /// Next is: what follows that one already plays.
    Stale,
}

/// What to do with `found`, looked up as what follows `asked`, now that
/// `current` is the current episode (the one playing, or else the last
/// played) and `playing` the one in the player.
fn next_step(
    asked: Option<EpisodeId>,
    current: Option<EpisodeId>,
    found: Option<EpisodeId>,
    playing: Option<EpisodeId>,
) -> NextStep {
    if asked != current {
        return NextStep::Stale;
    }
    match (found, playing) {
        (Some(found), Some(playing)) if found == playing => NextStep::Resume,
        (Some(_), _) => NextStep::Play,
        (None, Some(_)) => NextStep::Nothing,
        (None, None) => NextStep::Clear,
    }
}

/// The sleep timer as chosen, and when a timed one started.
#[derive(Debug, Default)]
pub struct Sleep {
    timer: SleepTimer,
    since: Option<Instant>,
    fading: bool,
    fades: Fades,
}

impl App {
    pub(super) fn bar_output(&mut self, output: PlayerBarOutput) {
        let player = self.player.clone();
        match output {
            PlayerBarOutput::PlayPause => {
                if self.open_unopened() {
                    return;
                }
                let (Some(player), Some(state)) =
                    (&player, self.now_playing.as_ref().map(|now| now.state))
                else {
                    return;
                };
                match state {
                    PlaybackState::Playing | PlaybackState::Buffering => player.pause(),
                    PlaybackState::Paused | PlaybackState::Stopped => {
                        self.release_hold();
                        player.play();
                    }
                }
            }
            PlayerBarOutput::SkipBack => {
                if let Some(now) = &self.now_playing {
                    let to = playback::skip_back(now.position);
                    self.seek(to);
                }
            }
            PlayerBarOutput::SkipForward => {
                if let Some(now) = &self.now_playing {
                    let to = playback::skip_forward(now.position, now.duration);
                    self.seek(to);
                }
            }
            PlayerBarOutput::Seek(to) => self.seek(to),
            PlayerBarOutput::Next => {
                let current = self.playing_id().or(self.after);
                self.play_next(current);
            }
            PlayerBarOutput::Rate(rate) => {
                let rate = playback::nearest_rate(rate);
                if let Some(player) = &player {
                    player.set_rate(rate);
                }
                self.bar.send(PlayerBarInput::Rate(rate));
                self.remember("playback-rate", rate);
            }
            PlayerBarOutput::Volume(volume) => {
                let volume = volume.clamp(0.0, 1.0);
                if let Some(player) = &player
                    && !self.sleep.fading
                {
                    player.set_volume(volume);
                }
                self.bar.send(PlayerBarInput::Volume(volume));
                self.remember("volume", volume);
            }
            PlayerBarOutput::SleepTimer(timer) => {
                // A fade under way stops, and playback carries on.
                self.cancel_fade();
                self.sleep.timer = timer;
                self.sleep.since = timer.length().map(|_| Instant::now());
                self.bar.send(PlayerBarInput::SleepTimer(timer));
            }
            PlayerBarOutput::OpenDetails => {
                let Some(now) = &self.now_playing else {
                    return;
                };
                let (id, show) = (now.id, now.show_id);
                // From the narrow layout's sheet: the details replace it.
                self.sheet.set_open(false);
                self.details_episode = Some((id, show));
                self.focus_details();
                self.widgets.details_split.set_show_sidebar(true);
                self.reload(Parts::DETAILS);
                self.load_details(id);
            }
        }
    }

    pub(super) fn seek(&mut self, to: Duration) {
        let Some(now) = &mut self.now_playing else {
            return;
        };
        now.position = to;
        // The restored episode, not yet opened, starts from there.
        self.last_position.set(Some((now.id, to)));
        if let Some(player) = self.player.as_ref().filter(|_| !now.is_unopened()) {
            player.seek(to);
        }
        self.bar.send(PlayerBarInput::Position(to));
        self.media.seeked(to);
    }

    /// Next Episode, and auto-continue when an episode ends: the queue's
    /// first, else the next in the list `current` was started from.
    pub(super) fn play_next(&self, current: Option<EpisodeId>) {
        let (Some(library), Some(lists)) = (self.library.clone(), self.lists()) else {
            return;
        };
        let source = self.source;
        self.sender.spawn_blocking(move || {
            let next = library
                .with_store(|store| loaders::queue::next_item(store, current, source, lists));
            AppCommand::PlayNext(current, next.ok().flatten().map(Box::new))
        });
    }

    /// What Next, or an episode's end, found to play after `asked`.
    pub(super) fn next_found(&mut self, asked: Option<EpisodeId>, item: Option<Box<EpisodeItem>>) {
        let found = item.as_ref().map(|item| item.episode.id);
        let current = self.playing_id().or(self.after);
        match (next_step(asked, current, found, self.playing_id()), item) {
            (NextStep::Play, Some(item)) => self.play_episode(&item),
            (NextStep::Resume, _) => self.resume(),
            (NextStep::Clear, _) => self.clear_player(),
            _ => {}
        }
    }

    /// Play the episode in the player, unless it plays already.
    fn resume(&mut self) {
        let Some(state) = self.now_playing.as_ref().map(|now| now.state) else {
            return;
        };
        if self.open_unopened() {
            return;
        }
        if matches!(state, PlaybackState::Paused | PlaybackState::Stopped) {
            self.release_hold();
            if let Some(player) = &self.player {
                player.play();
            }
        }
    }

    /// Fade out and pause once a timed sleep timer runs out.
    pub(super) fn check_sleep_timer(&mut self) {
        let due = match (self.sleep.timer.length(), self.sleep.since) {
            (Some(length), Some(since)) => since.elapsed() >= length,
            _ => false,
        };
        if !due || self.sleep.fading {
            return;
        }
        let Some(player) = self.player.clone() else {
            return;
        };
        self.sleep.fading = true;
        // The volume chosen, read as the fade goes: one chosen during the
        // fade is the one it fades from, and the one restored after it.
        let settings = self.settings.clone();
        let chosen = move || settings.double("volume");
        let input = self.sender.clone();
        let lower = player.clone();
        self.sleep.fades.start(
            playback::FADE,
            FADE_STEP,
            chosen.clone(),
            move |volume| lower.set_volume(volume),
            move || {
                player.pause();
                // The next play starts at the volume chosen, not silent.
                player.set_volume(chosen());
                input.input(AppMsg::SleepTimerDone);
            },
        );
    }

    /// Stop the sleep timer's fade, if it is under way, back at the volume
    /// chosen.
    fn cancel_fade(&mut self) {
        if !std::mem::take(&mut self.sleep.fading) {
            return;
        }
        self.sleep.fades.cancel();
        if let Some(player) = &self.player {
            player.set_volume(self.settings.double("volume"));
        }
    }

    /// The sleep timer's fade ended in a pause.
    pub(super) fn sleep_timer_done(&mut self) {
        self.sleep.fading = false;
        self.end_sleep_timer();
    }

    /// Whether the sleep timer stops playback when this episode ends.
    pub(super) fn sleeps_at_end(&self) -> bool {
        self.sleep.timer == SleepTimer::EndOfEpisode
    }

    /// The sleep timer has done its work, or the episode ended.
    pub(super) fn end_sleep_timer(&mut self) {
        if self.sleep.timer == SleepTimer::Off {
            return;
        }
        // A fade under way, the episode having ended during it, goes on.
        self.sleep.timer = SleepTimer::Off;
        self.sleep.since = None;
        self.bar.send(PlayerBarInput::SleepTimer(SleepTimer::Off));
    }

    /// What the details pane asks for.
    pub(super) fn details_output(&mut self, output: DetailsPaneOutput) {
        match output {
            DetailsPaneOutput::Close => self.widgets.details_split.set_show_sidebar(false),
            DetailsPaneOutput::Action(item, action) => {
                let source = self.details_source;
                self.row_action(*item, action, source);
            }
            DetailsPaneOutput::OpenShow(show) => {
                // The full-page details of the narrow layout would hide it.
                if self.widgets.details_split.is_collapsed() {
                    self.widgets.details_split.set_show_sidebar(false);
                }
                self.widgets.split_view.set_show_content(true);
                self.open_show(show);
            }
            DetailsPaneOutput::PlayFrom(item, start) => {
                self.take_source(item.episode.id, self.details_source);
                self.play_episode_from(&item, Some(start));
            }
        }
    }

    /// The episode's own cover arrived: the bar and the details pane show it.
    pub(super) fn episode_cover_arrived(&self, id: EpisodeId, path: PathBuf) {
        self.bar.send(PlayerBarInput::Cover(id, path.clone()));
        self.media.set_cover(id, path.clone());
        self.details.send(DetailsPaneInput::EpisodeCover(id, path));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_episode_ending_with_nothing_after_empties_the_player() {
        let (a, b) = (Some(EpisodeId(1)), Some(EpisodeId(2)));
        assert_eq!(next_step(a, a, b, a), NextStep::Play);
        assert_eq!(next_step(a, a, b, None), NextStep::Play, "after an end");
        assert_eq!(
            next_step(a, a, None, a),
            NextStep::Nothing,
            "Next, at the end"
        );
        assert_eq!(
            next_step(a, a, None, None),
            NextStep::Clear,
            "ended, nothing after"
        );
    }

    /// Two quick Nexts both find what follows the same episode: the
    /// second, arriving once that one plays, neither pauses it nor skips.
    #[test]
    fn a_second_quick_next_leaves_the_next_episode_playing() {
        let (a, b) = (Some(EpisodeId(1)), Some(EpisodeId(2)));
        assert_eq!(next_step(a, b, b, b), NextStep::Stale);
        assert_eq!(next_step(a, b, None, b), NextStep::Stale);
        // Found for the current one, and already in the player.
        assert_eq!(next_step(b, b, b, b), NextStep::Resume);
    }
}
