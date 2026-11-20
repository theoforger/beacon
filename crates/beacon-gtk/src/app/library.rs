// SPDX-License-Identifier: GPL-3.0-or-later

//! The data side of the window. Every read and write of the library runs on
//! a blocking worker, never on the UI thread; a job changes the store if
//! asked, then loads only the parts of the views it affects, and the window
//! applies the result when it arrives. Each part remembers its latest
//! request, so a slow result never overwrites a newer one.

use adw::prelude::*;
use beacon_core::StoreError;
use beacon_core::browse::RecencyGroup;
use beacon_core::model::{EpisodeId, LibraryCounts, ShowId, ShowPrefs};
use beacon_core::queue::Source;
use beacon_core::store::Store;
use chrono::{DateTime, Utc};
use gettextrs::gettext;

use super::loaders::queue::{self, Lists};
use super::loaders::{self, search};
use super::{App, AppCommand, toast};
use crate::navigation::Location;
use crate::ui::content::ContentInput;
use crate::ui::details_pane::DetailsPaneInput;
use crate::ui::errors;
use crate::ui::models::{EpisodeItem, QueueData, SearchResults, ShowCard, ShowPageData};
use crate::ui::player_bar::PlayerBarInput;
use crate::ui::sidebar::{Counts, SidebarInput};
use crate::ui::widgets::page_filters;

/// Where New's filter menu choices are remembered, by menu group.
pub(super) const NEW_KEYS: [(&str, &str); 3] = [
    (page_filters::SORT, "new-sort"),
    (page_filters::PLAYED, "new-filter"),
    (page_filters::DOWNLOADED, "new-downloaded"),
];

/// Which parts of the views a job reloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Parts {
    pub shows: bool,
    pub new: bool,
    pub page: bool,
    pub details: bool,
    pub counts: bool,
    /// The Queue view, and whether Next has anything to play.
    pub queue: bool,
    pub favorites: bool,
    pub downloaded: bool,
    /// The library search's results, when one shows.
    pub search: bool,
}

impl Parts {
    pub const ALL: Parts = Parts {
        shows: true,
        new: true,
        page: true,
        details: true,
        counts: true,
        queue: true,
        favorites: true,
        downloaded: true,
        search: true,
    };
    pub(super) const NONE: Parts = Parts {
        shows: false,
        new: false,
        page: false,
        details: false,
        counts: false,
        queue: false,
        favorites: false,
        downloaded: false,
        search: false,
    };
    /// Everything an episode's state shows up in.
    pub(super) const EPISODE: Parts = Parts::ALL;
    /// Where an episode got to: its progress bar in New and on its page,
    /// and the details. Not the Shows grid or the counts.
    pub(super) const PROGRESS: Parts = Parts {
        new: true,
        page: true,
        details: true,
        queue: true,
        favorites: true,
        downloaded: true,
        search: true,
        ..Parts::NONE
    };
    /// New's filters decide what follows an episode started from it, and
    /// what a search of New finds.
    pub(super) const NEW: Parts = Parts {
        new: true,
        queue: true,
        search: true,
        ..Parts::NONE
    };
    pub(super) const PAGE: Parts = Parts {
        page: true,
        ..Parts::NONE
    };
    pub(super) const DETAILS: Parts = Parts {
        details: true,
        ..Parts::NONE
    };
    pub(super) const SEARCH: Parts = Parts {
        search: true,
        ..Parts::NONE
    };

    /// A show's filters changed: its page, and the Queue's Next from (and
    /// a search of it) when the playing episode came from that show, whose
    /// filters decide what follows it.
    pub(super) fn show_prefs(show: ShowId, source: Option<Source>) -> Parts {
        let follows = source == Some(Source::Show(show));
        Parts {
            page: true,
            queue: follows,
            search: follows,
            ..Parts::NONE
        }
    }
}

/// What a job needs to know about the window, captured when it starts.
#[derive(Debug, Clone)]
struct Context {
    now: DateTime<Utc>,
    new_prefs: ShowPrefs,
    page: Option<ShowId>,
    details: Option<EpisodeId>,
    playing: Option<EpisodeId>,
    after: Option<EpisodeId>,
    source: Option<Source>,
    search: Option<(String, Location)>,
    show_search: Option<String>,
}

/// Generation numbers: the latest request for each part.
#[derive(Debug, Default)]
pub struct Requests {
    next: u64,
    shows: u64,
    new: u64,
    page: u64,
    details: u64,
    counts: u64,
    queue: u64,
    favorites: u64,
    downloaded: u64,
    search: u64,
    /// A podcast page asked to open, pushed by whichever page result is
    /// current when it arrives, so a reload started meanwhile cannot lose
    /// it.
    open: Option<ShowId>,
}

impl Requests {
    /// Make a new request the latest for each of `parts`; `open` asks for
    /// that show's page to be pushed.
    fn stamp(&mut self, parts: Parts, open: Option<ShowId>) -> u64 {
        self.next += 1;
        let generation = self.next;
        for (wanted, slot) in [
            (parts.shows, &mut self.shows),
            (parts.new, &mut self.new),
            (parts.page, &mut self.page),
            (parts.details, &mut self.details),
            (parts.counts, &mut self.counts),
            (parts.queue, &mut self.queue),
            (parts.favorites, &mut self.favorites),
            (parts.downloaded, &mut self.downloaded),
            (parts.search, &mut self.search),
        ] {
            if wanted {
                *slot = generation;
            }
        }
        if open.is_some() {
            self.open = open;
        }
        generation
    }

    fn current_page(&self, generation: u64) -> bool {
        self.page == generation
    }

    /// Whether the page of `show`, just loaded, is to be pushed: once.
    fn opens(&mut self, show: ShowId) -> bool {
        let opens = self.open == Some(show);
        if opens {
            self.open = None;
        }
        opens
    }
}

#[derive(Debug, Default)]
pub struct Loaded {
    generation: u64,
    cards: Option<Vec<ShowCard>>,
    new: Option<(Vec<(RecencyGroup, EpisodeItem)>, ShowPrefs)>,
    page: Option<Option<ShowPageData>>,
    details: Option<Option<EpisodeItem>>,
    counts: Option<LibraryCounts>,
    queue: Option<QueueData>,
    favorites: Option<Vec<EpisodeItem>>,
    downloaded: Option<Vec<EpisodeItem>>,
    search: Option<SearchResults>,
}

fn load(store: &Store, parts: Parts, context: &Context) -> Result<Loaded, StoreError> {
    let mut loaded = Loaded::default();
    if parts.shows {
        loaded.cards = Some(loaders::show_cards(store)?);
    }
    if parts.new {
        let items = loaders::new_items(store, context.now, context.new_prefs)?;
        loaded.new = Some((items, context.new_prefs));
    }
    if parts.page {
        loaded.page = Some(match context.page {
            Some(id) => loaders::show_page(store, id, context.show_search.as_deref())?,
            None => None,
        });
    }
    if parts.details {
        loaded.details = Some(match context.details {
            Some(id) => loaders::episode_item(store, id)?,
            None => None,
        });
    }
    if parts.counts {
        loaded.counts = Some(store.counts()?);
    }
    if parts.favorites {
        loaded.favorites = Some(loaders::favorite_items(store)?);
    }
    if parts.downloaded {
        loaded.downloaded = Some(loaders::downloaded_items(store)?);
    }
    if parts.search
        && let Some((query, section)) = &context.search
    {
        let episodes = section_episodes(store, *section, context)?;
        loaded.search = Some(search::search(store, query, *section, episodes)?);
    }
    if parts.queue {
        loaded.queue = Some(queue(store, context)?);
    }
    Ok(loaded)
}

/// The Queue view's lists as `context` has them.
fn queue(store: &Store, context: &Context) -> Result<QueueData, StoreError> {
    let lists = Lists {
        now: context.now,
        new_prefs: context.new_prefs,
    };
    queue::queue_data(
        store,
        context.playing,
        context.playing.or(context.after),
        context.source,
        lists,
    )
}

/// The podcast page's search, when it is of the show on the page: one of
/// a show left behind does not narrow the next.
fn page_query(page: Option<ShowId>, search: &Option<(ShowId, String)>) -> Option<String> {
    search
        .as_ref()
        .filter(|(show, _)| Some(*show) == page)
        .map(|(_, query)| query.clone())
}

/// A section's episodes, in the order its view shows them, for its search.
fn section_episodes(
    store: &Store,
    section: Location,
    context: &Context,
) -> Result<Vec<EpisodeItem>, StoreError> {
    Ok(match section {
        Location::Shows => Vec::new(),
        Location::New => loaders::new_items(store, context.now, context.new_prefs)?
            .into_iter()
            .map(|(_, item)| item)
            .collect(),
        Location::Favorites => loaders::favorite_items(store)?,
        Location::Downloaded => loaders::downloaded_items(store)?,
        // Only what the Queue draws.
        Location::Queue => crate::ui::sections::queue::drawn(&queue(store, context)?),
    })
}

impl App {
    /// The library's time now, when there is a library.
    pub(super) fn now(&self) -> Option<DateTime<Utc>> {
        self.library.as_ref().map(|library| library.now())
    }

    fn context(&self) -> Option<Context> {
        Some(Context {
            now: self.now()?,
            new_prefs: self.new_prefs(),
            page: self.last_show,
            details: self.details_episode.map(|(episode, _)| episode),
            playing: self.playing_id(),
            after: self.after,
            source: self.source,
            search: self.search.clone(),
            show_search: page_query(self.last_show, &self.show_search),
        })
    }

    /// Where a list's order comes from when it is read again.
    pub(super) fn lists(&self) -> Option<Lists> {
        Some(Lists {
            now: self.now()?,
            new_prefs: self.new_prefs(),
        })
    }

    /// New's sort and filters, as remembered in settings.
    fn new_prefs(&self) -> ShowPrefs {
        NEW_KEYS
            .iter()
            .fold(ShowPrefs::default(), |prefs, (group, key)| {
                page_filters::apply(prefs, group, self.settings.string(key).as_str())
            })
    }

    /// Run `change` on the store in the background, then reload `parts`.
    pub(super) fn job(
        &mut self,
        parts: Parts,
        open_page: bool,
        change: impl FnOnce(&mut Store) -> Result<(), StoreError> + Send + 'static,
    ) {
        let (Some(library), Some(context)) = (self.library.clone(), self.context()) else {
            return;
        };
        let open = context.page.filter(|_| open_page);
        let generation = self.requests.stamp(parts, open);
        self.sender.spawn_blocking(move || {
            let result = library.with_store(|store| {
                change(store)?;
                load(store, parts, &context)
            });
            AppCommand::Loaded(Box::new(result.map(|mut loaded| {
                loaded.generation = generation;
                loaded
            })))
        });
    }

    /// Reload `parts` without changing anything.
    pub(super) fn reload(&mut self, parts: Parts) {
        self.job(parts, false, |_| Ok(()));
    }

    pub(super) fn loaded(&mut self, result: Result<Loaded, StoreError>) {
        let loaded = match result {
            Ok(loaded) => loaded,
            Err(err) => {
                tracing::error!("could not read the library: {err}");
                // A page that failed to load is not pushed by a later one.
                self.requests.open = None;
                toast(&self.widgets.toasts, &errors::store(&err));
                return;
            }
        };
        let generation = loaded.generation;
        let current = |latest: u64| latest == generation;

        if let Some(cards) = loaded.cards.filter(|_| current(self.requests.shows)) {
            self.has_shows = !cards.is_empty();
            self.export.set_enabled(self.has_shows);
            self.titles = cards.iter().map(|c| (c.id, c.title.clone())).collect();
            self.content.send(ContentInput::SetShows(cards));
        }
        if let Some((items, prefs)) = loaded.new.filter(|_| current(self.requests.new)) {
            self.content.send(ContentInput::SetNew {
                items,
                prefs,
                has_shows: self.has_shows,
            });
        }
        let page = loaded
            .page
            .filter(|_| self.requests.current_page(generation));
        if let Some(None) = page {
            self.requests.open = None;
        }
        if let Some(Some(page)) = page {
            if self.subscribed_toast == Some(page.show.id) {
                self.subscribed_toast = None;
                toast(
                    &self.widgets.toasts,
                    &gettext("Subscribed to {show}").replace("{show}", &page.show.info.title),
                );
            }
            if self.requests.opens(page.show.id) {
                self.content.send(ContentInput::OpenShow(Box::new(page)));
                self.widgets.split_view.set_show_content(true);
            } else {
                self.content.send(ContentInput::UpdateShow(Box::new(page)));
            }
        }
        if let Some(details) = loaded.details.filter(|_| current(self.requests.details)) {
            match details {
                Some(item) => self.details.send(DetailsPaneInput::Show(Box::new(item))),
                None => self.details.send(DetailsPaneInput::Clear),
            }
        }
        if let Some(counts) = loaded.counts.filter(|_| current(self.requests.counts)) {
            self.sidebar.send(SidebarInput::SetCounts(Counts {
                shows: counts.shows_with_new,
                new: counts.new_episodes,
                queue: counts.queue,
            }));
        }
        if let Some(items) = loaded
            .favorites
            .filter(|_| current(self.requests.favorites))
        {
            self.content.send(ContentInput::SetFavorites(items));
        }
        if let Some(items) = loaded
            .downloaded
            .filter(|_| current(self.requests.downloaded))
        {
            self.content.send(ContentInput::SetDownloaded(items));
        }
        if let Some(results) = loaded.search.filter(|_| current(self.requests.search)) {
            // A search that ended meanwhile shows nothing.
            if self.search.as_ref() == Some(&(results.query.clone(), results.section)) {
                self.content
                    .send(ContentInput::SetSearch(Box::new(results)));
            }
        }
        if let Some(queue) = loaded.queue.filter(|_| current(self.requests.queue)) {
            self.bar.send(PlayerBarInput::HasNext(queue.next.is_some()));
            self.up_next = queue.next.as_ref().map(|item| item.episode.clone());
            self.preload_next();
            self.content.send(ContentInput::SetQueue(Box::new(queue)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shows_search_narrows_only_its_own_page() {
        let search = Some((ShowId(1), "salt".to_owned()));
        assert_eq!(
            page_query(Some(ShowId(1)), &search).as_deref(),
            Some("salt")
        );
        assert_eq!(page_query(Some(ShowId(2)), &search), None);
        assert_eq!(page_query(None, &search), None);
    }

    #[test]
    fn news_filters_reload_its_search() {
        // New's search results are filtered with New's choices.
        assert_eq!(
            (Parts::NEW.new, Parts::NEW.queue, Parts::NEW.search),
            (true, true, true)
        );
    }

    #[test]
    fn a_shows_filters_reload_the_queue_when_it_plays_from_that_show() {
        let parts = Parts::show_prefs(ShowId(1), Some(Source::Show(ShowId(1))));
        assert!(parts.page && parts.queue && parts.search);
        let parts = Parts::show_prefs(ShowId(1), Some(Source::Show(ShowId(2))));
        assert_eq!(parts, Parts::PAGE);
        assert_eq!(Parts::show_prefs(ShowId(1), Some(Source::New)), Parts::PAGE);
    }

    #[test]
    fn an_open_survives_a_reload_that_supersedes_it() {
        let mut requests = Requests::default();
        let open = requests.stamp(Parts::PAGE, Some(ShowId(1)));
        // A download finishing, or a pause, reloads the page meanwhile.
        let reload = requests.stamp(Parts::PROGRESS, None);
        assert!(!requests.current_page(open));
        assert!(requests.current_page(reload));
        assert!(requests.opens(ShowId(1)));
        // Once opened, later reloads only update it.
        assert!(!requests.opens(ShowId(1)));
    }

    #[test]
    fn opening_another_show_drops_the_first_open() {
        let mut requests = Requests::default();
        requests.stamp(Parts::PAGE, Some(ShowId(1)));
        requests.stamp(Parts::PAGE, Some(ShowId(2)));
        assert!(!requests.opens(ShowId(1)));
        assert!(requests.opens(ShowId(2)));
    }

    #[test]
    fn a_reload_of_other_parts_keeps_the_pending_open() {
        let mut requests = Requests::default();
        let open = requests.stamp(Parts::PAGE, Some(ShowId(1)));
        requests.stamp(Parts::NEW, None);
        assert!(requests.current_page(open));
        assert!(requests.opens(ShowId(1)));
    }
}
