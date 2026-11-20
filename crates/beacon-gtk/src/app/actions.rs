// SPDX-License-Identifier: GPL-3.0-or-later

//! What the views ask for: row actions, opening and leaving shows,
//! subscribing and unsubscribing, and refreshing, each done as a background
//! job on the store (`library.rs`).

use std::time::Duration;

use adw::prelude::*;
use beacon_core::model::{EpisodeChange, EpisodeId, ShowId};
use beacon_core::queue::Source;
use beacon_core::services::library::RefreshSummary;
use beacon_core::{LibraryError, StoreError};
use gettextrs::{gettext, ngettext};
use url::Url;

use super::library::{NEW_KEYS, Parts};
use super::{App, AppCommand, AppMsg, toast};
use crate::ui::content::{ContentInput, ContentOutput, SearchScope};
use crate::ui::details_pane::DetailsPaneInput;
use crate::ui::dialogs::confirm;
use crate::ui::errors;
use crate::ui::models::{EpisodeItem, RowAction};
use crate::ui::widgets::page_filters;
use crate::ui::widgets::selection_bar::Bulk;

impl App {
    pub(super) fn handle_content(&mut self, output: ContentOutput, root: &adw::ApplicationWindow) {
        match output {
            ContentOutput::ClearQueue(queued) => self.clear_queue(queued),
            ContentOutput::DeleteAllDownloads(ids) => {
                self.confirm_delete_downloads(ids, true, root);
            }
            ContentOutput::Action(item, action, source) => {
                self.row_action(*item, action, source);
            }
            ContentOutput::OpenShow(id) => self.open_show(id),
            ContentOutput::GoBack => self.go_back(),
            ContentOutput::Change(ids, Bulk::Change(change)) => self.change_episodes(ids, change),
            ContentOutput::Change(ids, Bulk::Download) => self.start_downloads(ids),
            ContentOutput::DownloadAll(ids) => self.confirm_download_all(ids, root),
            ContentOutput::NewPrefsChanged(prefs) => {
                for (group, value) in page_filters::states(&prefs) {
                    let Some((_, key)) = NEW_KEYS.iter().find(|(g, _)| *g == group) else {
                        continue;
                    };
                    if let Err(err) = self.settings.set_string(key, value) {
                        tracing::warn!("could not remember the New filters: {err}");
                    }
                }
                self.reload(Parts::NEW);
            }
            ContentOutput::ShowPrefsChanged(id, prefs) => {
                let parts = Parts::show_prefs(id, self.source);
                self.job(parts, false, move |store| store.set_show_prefs(id, prefs));
            }
            ContentOutput::MarkAll(id, played) => {
                if let Some(now) = self.now() {
                    self.job(Parts::EPISODE, false, move |store| {
                        if played {
                            store.mark_all_played(id, now).map(|_| ())
                        } else {
                            store.mark_all_unplayed(id).map(|_| ())
                        }
                    });
                }
            }
            ContentOutput::Unsubscribe(id) => self.confirm_unsubscribe(id, root),
            ContentOutput::FeedAddressCopied => {
                toast(&self.widgets.toasts, &gettext("Feed address copied"));
            }
            ContentOutput::Subscribe(url) => self.subscribe(url),
            ContentOutput::SearchDirectory(words) => self.search_directory(words),
            ContentOutput::LookupDirectory(id) => self.lookup_directory(id),
            ContentOutput::Preview(item) => self.preview(*item),
            ContentOutput::Search(SearchScope::Section(section), query) => {
                let query = query.map(|q| (q, section));
                let changed = self.search != query;
                self.search = query;
                if changed && self.search.is_some() {
                    self.reload(Parts::SEARCH);
                }
            }
            ContentOutput::Search(SearchScope::Show(show), query) => {
                // A show's search bar closing as another show opens on its
                // page changes nothing.
                if self.last_show != Some(show) {
                    return;
                }
                let query = query.map(|q| (show, q));
                if self.show_search != query {
                    self.show_search = query;
                    self.reload(Parts::PAGE);
                }
            }
        }
    }

    /// Selection mode's actions: one change to every selected episode.
    fn change_episodes(&mut self, ids: Vec<EpisodeId>, change: EpisodeChange) {
        let Some(now) = self.now() else {
            return;
        };
        self.job(Parts::EPISODE, false, move |store| {
            store.change_episodes(&ids, change, now)
        });
    }

    /// `source` is the list the row is in; `None` (the Queue's own rows)
    /// keeps what plays after the playing episode as it was.
    pub(super) fn row_action(
        &mut self,
        item: EpisodeItem,
        action: RowAction,
        source: Option<Source>,
    ) {
        let Some(now) = self.now() else {
            return;
        };
        let id = item.episode.id;
        let state = item.episode.state.clone();
        match action {
            RowAction::Play => {
                self.take_source(id, source);
                self.play_episode(&item);
            }
            RowAction::ShowDetails => {
                if source.is_some() || self.details_episode.map(|(e, _)| e) != Some(id) {
                    self.details_source = source;
                }
                // Show what the row already knows at once; viewing clears
                // the blue dot for good, which the reload then shows.
                self.details_episode = Some((id, item.episode.show_id));
                self.details.send(DetailsPaneInput::Show(Box::new(item)));
                // The episode's own cover, as GNOME Podcasts shows it in its
                // details (rows keep the show's), and its chapters.
                self.load_details(id);
                self.focus_details();
                self.widgets.details_split.set_show_sidebar(true);
                self.job(Parts::EPISODE, false, move |store| store.mark_seen(id));
            }
            RowAction::ToggleQueue => {
                let queued = item.in_queue;
                self.job(Parts::EPISODE, false, move |store| {
                    if queued {
                        store.dequeue(id)
                    } else {
                        store.enqueue(id)
                    }
                });
            }
            RowAction::ToggleDownload => self.toggle_download(&item),
            RowAction::ToggleFavorite => {
                self.job(Parts::EPISODE, false, move |store| {
                    store.set_favorite(id, !state.favorite)
                });
            }
            // Never touches the queue.
            RowAction::TogglePlayed => {
                self.job(Parts::EPISODE, false, move |store| {
                    store.set_played(id, !state.played, now)
                });
            }
            RowAction::MoveUp | RowAction::MoveDown => {
                let up = action == RowAction::MoveUp;
                self.job(Parts::EPISODE, false, move |store| {
                    store.step_queued(id, up)
                });
            }
            // `id` is the row dropped on, whose place the dragged one takes.
            RowAction::MoveHere(dragged) => {
                self.job(Parts::EPISODE, false, move |store| {
                    store.drop_queued(dragged, id)
                });
            }
            // The playing episode goes back to its start, which is then
            // saved as it plays; any other has its saved position cleared.
            RowAction::ResetProgress => {
                if self.playing_id() == Some(id) {
                    self.seek(Duration::ZERO);
                }
                self.job(Parts::EPISODE, false, move |store| {
                    store.set_position(id, Duration::ZERO)
                });
            }
        }
    }

    /// An episode about to start from a list: what follows it comes from
    /// that list. Pausing or resuming the playing one changes nothing.
    pub(super) fn take_source(&mut self, id: EpisodeId, source: Option<Source>) {
        if let Some(source) = source.filter(|_| self.playing_id() != Some(id)) {
            self.source = Some(source);
            if let Err(err) = self.settings.set_string("play-source", &source.key()) {
                tracing::warn!("could not remember the list playing: {err}");
            }
        }
    }

    /// The list and the episode Next from carries on after, as last saved.
    pub(super) fn restore_play_source(&mut self) {
        self.source = Source::from_key(&self.settings.string("play-source"));
        let last = self.settings.int64("last-episode");
        self.after = (last > 0).then_some(EpisodeId(last));
    }

    pub(super) fn open_show(&mut self, id: ShowId) {
        self.set_last_show(id);
        self.job(Parts::PAGE, true, |_| Ok(()));
    }

    /// The podcast page shows `id` from now on; another show's search
    /// does not carry over to it.
    fn set_last_show(&mut self, id: ShowId) {
        if self.last_show != Some(id) {
            self.show_search = None;
        }
        self.last_show = Some(id);
    }

    fn confirm_unsubscribe(&self, id: ShowId, root: &adw::ApplicationWindow) {
        let input = self.sender.clone();
        confirm::dialog(
            &gettext("Unsubscribe From {show}?").replace("{show}", &self.show_title(id)),
            &gettext(
                "Its episodes, your progress in them and your favorites from it are removed from your library",
            ),
            &gettext("_Unsubscribe"),
            adw::ResponseAppearance::Destructive,
            move || input.input(AppMsg::ConfirmUnsubscribe(id)),
        )
        .present(Some(root));
    }

    /// A show's title as last loaded, without touching the store.
    fn show_title(&self, id: ShowId) -> String {
        self.titles.get(&id).cloned().unwrap_or_default()
    }

    pub(super) fn unsubscribe(&mut self, id: ShowId) {
        if self.details_episode.is_some_and(|(_, show)| show == id) {
            self.details_episode = None;
        }
        if self.last_show == Some(id) {
            self.last_show = None;
        }
        self.content.send(ContentInput::CloseShow);
        let title = self.show_title(id);
        if let Some(library) = self.library.clone() {
            self.sender
                .spawn_blocking(move || AppCommand::Unsubscribed(library.unsubscribe(id)));
        }
        toast(
            &self.widgets.toasts,
            &gettext("Unsubscribed from {show}").replace("{show}", &title),
        );
        self.schedule_sync(super::sync::AFTER_SUBSCRIBING);
    }

    /// The show is gone, and its downloaded files: stop downloading its
    /// episodes.
    pub(super) fn unsubscribed(&mut self, result: Result<Vec<EpisodeId>, StoreError>) {
        match result {
            Ok(episodes) => self.cancel_downloads(&episodes),
            Err(err) => {
                tracing::error!("could not unsubscribe: {err}");
                toast(&self.widgets.toasts, &errors::store(&err));
            }
        }
        self.reload(Parts::ALL);
    }

    pub(super) fn subscribed(&mut self, url: &Url, result: Result<ShowId, LibraryError>) {
        self.content.send(ContentInput::SubscribeDone);
        match result {
            Ok(id) => {
                self.set_last_show(id);
                // The toast names the show once its page has loaded.
                self.subscribed_toast = Some(id);
                self.job(Parts::ALL, true, |_| Ok(()));
                self.request_sync(false);
            }
            Err(LibraryError::AlreadySubscribed(id)) => {
                self.open_show(id);
                toast(
                    &self.widgets.toasts,
                    &errors::library(&LibraryError::AlreadySubscribed(id)),
                );
            }
            Err(err) => {
                tracing::warn!("could not subscribe to {url}: {err}");
                toast(&self.widgets.toasts, &errors::library(&err));
            }
        }
    }

    /// Refresh every feed; `at_startup` for the one when the app opens.
    pub(super) fn start_refresh(&self, at_startup: bool) {
        let Some(library) = self.library.clone() else {
            return;
        };
        self.refresh.set_enabled(false);
        self.content.send(ContentInput::Refreshing(true));
        self.sender
            .spawn(async move { AppCommand::Refreshed(library.refresh_all().await, at_startup) });
    }

    pub(super) fn refreshed(
        &mut self,
        result: Result<RefreshSummary, StoreError>,
        at_startup: bool,
    ) {
        self.refresh.set_enabled(true);
        self.content.send(ContentInput::Refreshing(false));
        let summary = match result {
            Ok(summary) => summary,
            Err(err) => {
                tracing::error!("could not read the library to refresh it: {err}");
                toast(&self.widgets.toasts, &errors::store(&err));
                return;
            }
        };
        self.reload(Parts::ALL);
        for (show, err) in &summary.failed {
            tracing::warn!("could not refresh show {show:?}: {err}");
        }
        if let Some(message) = refresh_message(&summary, at_startup) {
            toast(&self.widgets.toasts, &message);
        }
        self.request_sync(false);
    }
}

/// What a finished refresh says: failures first, then what was found. One
/// the listener asked for also says that nothing was found; the one at
/// startup then says nothing, rather than at every launch.
fn refresh_message(summary: &RefreshSummary, at_startup: bool) -> Option<String> {
    if !summary.failed.is_empty() {
        let n = summary.failed.len() as u32;
        return Some(
            ngettext(
                "Could not refresh {n} podcast",
                "Could not refresh {n} podcasts",
                n,
            )
            .replace("{n}", &n.to_string()),
        );
    }
    match summary.added {
        0 if at_startup => None,
        0 => Some(gettext("No new episodes")),
        n => Some(
            ngettext("{n} new episode", "{n} new episodes", n as u32)
                .replace("{n}", &n.to_string()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(added: usize) -> RefreshSummary {
        RefreshSummary {
            added,
            failed: Vec::new(),
        }
    }

    #[test]
    fn a_refresh_says_what_it_found() {
        assert_eq!(
            refresh_message(&summary(0), false).unwrap(),
            "No new episodes"
        );
        assert_eq!(
            refresh_message(&summary(1), false).unwrap(),
            "1 new episode"
        );
        assert_eq!(
            refresh_message(&summary(3), false).unwrap(),
            "3 new episodes"
        );
    }

    #[test]
    fn the_refresh_at_startup_is_quiet_unless_something_happened() {
        assert_eq!(refresh_message(&summary(0), true), None);
        assert_eq!(
            refresh_message(&summary(2), true).unwrap(),
            "2 new episodes"
        );
        let failed = RefreshSummary {
            added: 0,
            failed: vec![(ShowId(1), LibraryError::ShowNotFound(ShowId(1)))],
        };
        assert_eq!(
            refresh_message(&failed, true).unwrap(),
            "Could not refresh 1 podcast"
        );
    }
}
