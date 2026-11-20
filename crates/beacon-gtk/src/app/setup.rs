// SPDX-License-Identifier: GPL-3.0-or-later

//! Building the window: the three columns, the views wired to the window,
//! the window's actions, the library and the player.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use beacon_core::services::library::Library;
use gettextrs::gettext;
use gtk::{gio, glib};

use super::sender::AppSender;
use super::{
    App, AppMsg, AppWidgets, DETAILS_WIDTH, controls, data, directory, library, media, opml,
    playback, sync, toast, window,
};
use crate::config::APP_ID;
use crate::navigation::Location;
use crate::ui::content::Content;
use crate::ui::details_pane::DetailsPane;
use crate::ui::dialogs::about;
use crate::ui::player_bar::{PlayerBar, PlayerBarInput, PlayerBarOutput};
use crate::ui::sidebar::{Sidebar, SidebarOutput};
use crate::ui::{errors, labels};

impl App {
    /// Build the window's contents into `root`, its views and actions
    /// reporting to `sender`.
    pub(super) fn init(root: &adw::ApplicationWindow, sender: &AppSender) -> Self {
        let sidebar = Sidebar::default();
        let s = sender.clone();
        sidebar.connect_output(move |output| {
            s.input(match output {
                SidebarOutput::Activated(location) => AppMsg::Navigate(location),
                SidebarOutput::AddPodcast => AppMsg::AddPodcast,
            });
        });
        let content = Content::default();
        let s = sender.clone();
        content.connect_output(move |output| s.input(AppMsg::Content(output)));
        let details = DetailsPane::default();
        let s = sender.clone();
        details.connect_output(move |output| s.input(AppMsg::Details(output)));
        let bar = PlayerBar::default();
        let s = sender.clone();
        bar.connect_output(move |output| s.input(AppMsg::Bar(output)));
        let (refresh_action, import_action, export_action) = add_actions(root, sender);

        let settings = gio::Settings::new(APP_ID);
        // Before the library opens, so nothing of it is held.
        data::erase_if_pending(&settings);
        let library = Library::open(&data::data_dir(), &data::cache_dir());
        let open_error = library.as_ref().err().map(errors::store);
        if let Err(err) = &library {
            tracing::error!("could not open the library: {err}");
        }

        let widgets = widgets(root, &sidebar, &content, &details);
        let library = library.ok().map(Arc::new);
        let mut model = App {
            widgets,
            sender: sender.clone(),
            settings,
            sync: sync::Sync::new(library.as_ref()),
            library,
            last_show: None,
            details_episode: None,
            source: None,
            details_source: None,
            after: None,
            up_next: None,
            requests: library::Requests::default(),
            has_shows: false,
            titles: HashMap::new(),
            subscribed_toast: None,
            refresh: refresh_action,
            details_origin: Rc::default(),
            player: None,
            player_error: None,
            media: media::Media::default(),
            frame: adw::ToolbarView::builder()
                .bottom_bar_style(adw::ToolbarStyle::RaisedBorder)
                .build(),
            sheet: adw::BottomSheet::builder()
                .can_open(false)
                .reveal_bottom_bar(false)
                .build(),
            now_playing: None,
            last_position: Rc::default(),
            sidebar,
            content,
            details,
            bar,
            sleep: controls::Sleep::default(),
            downloads: Rc::default(),
            directory: directory::Directory::new(),
            search: None,
            show_search: None,
            opml: opml::Opml::default(),
            import: import_action,
            export: export_action,
            data_page: glib::WeakRef::new(),
        };

        // The details toggle and the pane stay in step whichever side changes.
        model
            .content
            .widgets()
            .details_toggle()
            .bind_property("active", &model.widgets.details_split, "show-sidebar")
            .bidirectional()
            .sync_create()
            .build();

        model.build_frame(root);
        root.add_breakpoint(model.narrow_breakpoint());
        model.manage_focus();
        model.content.widgets().capture_typing(root);

        model
            .bar
            .send(PlayerBarInput::Volume(model.settings.double("volume")));
        model
            .bar
            .send(PlayerBarInput::Rate(beacon_core::playback::nearest_rate(
                model.settings.double("playback-rate"),
            )));
        match playback::start_player(&model.settings, sender) {
            Ok(player) => {
                model.player = Some(player);
                model.media.start(sender);
                playback::watch_network(sender);
            }
            Err(err) => {
                tracing::warn!("{err}");
                model.player_error = Some(err);
            }
        }

        model.restore_window_state(root);
        model.restore_play_source();
        let settings = model.settings.clone();
        let library = model.library.clone();
        let last_position = model.last_position.clone();
        let sync_on_close = model.sync.on_close();
        let closing = Rc::new(Cell::new(false));
        let s = sender.clone();
        root.connect_close_request(move |window| {
            if closing.get() {
                return glib::Propagation::Proceed;
            }
            window::save_window_state(&settings, window);
            playback::save_on_close(library.as_ref(), &last_position);
            if !sync_on_close.get() {
                return glib::Propagation::Proceed;
            }
            // One last sync, out of sight; it closes the window when done.
            closing.set(true);
            window.set_visible(false);
            s.input(AppMsg::Sync(sync::SyncMsg::Closing));
            glib::Propagation::Stop
        });

        model.refresh.set_enabled(model.library.is_some());
        model.import.set_enabled(model.library.is_some());
        model.export.set_enabled(false);
        match open_error {
            Some(message) => toast(&model.widgets.toasts, &message),
            None => {
                model.reload(library::Parts::ALL);
                model.restore_last_episode();
                model.load_sync();
                model.sync_periodically();
                // New episodes since last time, as GNOME Podcasts looks for
                // them (`refresh-on-startup`).
                if model.settings.boolean("refresh-on-startup") {
                    model.start_refresh(true);
                }
                // Old downloads, if Preferences asks (`app/downloads.rs`).
                model.schedule_cleanup();
            }
        }

        model
    }
}

/// The window's actions: About, Preferences, Search, Back, Refresh Feeds,
/// the details pane, the player bar's Play or Pause (for its shortcut), and
/// Import and Export Subscriptions. Returns Refresh
/// Feeds, Import and Export, which are unavailable without a library (and
/// Export without shows).
fn add_actions(
    root: &adw::ApplicationWindow,
    sender: &AppSender,
) -> (gio::SimpleAction, gio::SimpleAction, gio::SimpleAction) {
    let window = root.downgrade();
    let about = gio::ActionEntry::builder("about")
        .activate(move |_: &adw::ApplicationWindow, _, _| {
            if let Some(window) = window.upgrade() {
                about::present(&window);
            }
        })
        .build();
    let message = |name: &str, message: fn() -> AppMsg| {
        let s = sender.clone();
        gio::ActionEntry::builder(name)
            .activate(move |_: &adw::ApplicationWindow, _, _| s.input(message()))
            .build()
    };
    root.add_action_entries([
        about,
        message("search", || AppMsg::ToggleSearch),
        message("back", || AppMsg::GoBack),
        message("details", || AppMsg::ToggleDetails),
        message("preferences", || AppMsg::Preferences),
        message("play-pause", || AppMsg::Bar(PlayerBarOutput::PlayPause)),
    ]);
    let refresh = gio::SimpleAction::new("refresh", None);
    let s = sender.clone();
    refresh.connect_activate(move |_, _| s.input(AppMsg::Refresh));
    root.add_action(&refresh);
    // Fetch All Feeds Again, from the Data page, is unavailable whenever
    // Refresh is.
    let fetch_again = gio::SimpleAction::new("fetch-all-again", None);
    let s = sender.clone();
    fetch_again.connect_activate(move |_, _| s.input(AppMsg::FetchAllAgain));
    refresh
        .bind_property("enabled", &fetch_again, "enabled")
        .sync_create()
        .build();
    root.add_action(&fetch_again);
    let opml = |name: &str, message: fn() -> opml::OpmlMsg| {
        let action = gio::SimpleAction::new(name, None);
        let s = sender.clone();
        action.connect_activate(move |_, _| s.input(AppMsg::Opml(message())));
        root.add_action(&action);
        action
    };
    add_skip_shortcuts(root, sender);
    let import = opml("import", || opml::OpmlMsg::Import);
    let export = opml("export", || opml::OpmlMsg::Export);
    (refresh, import, export)
}

/// Ctrl+Left goes back 10 seconds and Ctrl+Right forward 30, as in GNOME
/// Podcasts, and Shift+Ctrl+Right plays the next episode (the HIG's
/// Shift+Ctrl for extending a function). Not app accelerators, which GTK
/// runs before the focused widget: a text field keeps them, to move and
/// select by word. Caught before a list sees them, since a list moves its
/// focus with them.
fn add_skip_shortcuts(root: &adw::ApplicationWindow, sender: &AppSender) {
    let shortcuts = gtk::ShortcutController::new();
    shortcuts.set_propagation_phase(gtk::PropagationPhase::Capture);
    for trigger in [SKIP_BACK, SKIP_FORWARD, NEXT_EPISODE] {
        let s = sender.clone();
        let callback = gtk::CallbackAction::new(move |widget, _| {
            let typing = widget
                .root()
                .and_then(|root| root.focus())
                .is_some_and(|focus| focus.is::<gtk::Text>());
            if typing {
                return glib::Propagation::Proceed;
            }
            s.input(AppMsg::Bar(match trigger {
                SKIP_BACK => PlayerBarOutput::SkipBack,
                SKIP_FORWARD => PlayerBarOutput::SkipForward,
                _ => PlayerBarOutput::Next,
            }));
            glib::Propagation::Stop
        });
        shortcuts.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string(trigger),
            Some(callback),
        ));
    }
    root.add_controller(shortcuts);
}

/// The window's playback keys, also listed in `data/shortcuts-dialog.ui`.
pub(crate) const SKIP_BACK: &str = "<Control>Left";
pub(crate) const SKIP_FORWARD: &str = "<Control>Right";
pub(crate) const NEXT_EPISODE: &str = "<Shift><Control>Right";
/// All three, for the tests.
#[cfg(test)]
pub(crate) const PLAYBACK_KEYS: [&str; 3] = [SKIP_BACK, SKIP_FORWARD, NEXT_EPISODE];

/// The main view: sidebar, content and details. `build_frame` sets it into
/// the window's frame, inside the toasts.
fn widgets(
    root: &adw::ApplicationWindow,
    sidebar: &Sidebar,
    content: &Content,
    details: &DetailsPane,
) -> AppWidgets {
    root.set_title(Some(&gettext("Beacon")));
    root.set_width_request(360);
    root.set_height_request(294);
    let toasts = adw::ToastOverlay::new();

    let content_page = adw::NavigationPage::builder()
        .title(labels::title(Location::ALL[0]))
        .tag("content")
        .child(content)
        .build();
    let split_view = adw::NavigationSplitView::builder()
        .sidebar(
            &adw::NavigationPage::builder()
                .title(gettext("Beacon"))
                .tag("sidebar")
                .child(sidebar)
                .build(),
        )
        .content(&content_page)
        .build();
    let details_split = details_split(&split_view, details);
    AppWidgets {
        toasts,
        details_split,
        split_view,
        content_page,
    }
}

/// The details pane beside the rest, closed at first. Pinned: unpinned,
/// the split view shows its sidebar whenever it stops being collapsed, so
/// widening the window would always open the pane; the narrow breakpoint
/// hides it itself, and puts back what it was.
pub(crate) fn details_split(
    content: &impl IsA<gtk::Widget>,
    details: &impl IsA<gtk::Widget>,
) -> adw::OverlaySplitView {
    adw::OverlaySplitView::builder()
        .sidebar_position(gtk::PackType::End)
        .show_sidebar(false)
        .pin_sidebar(true)
        .max_sidebar_width(DETAILS_WIDTH)
        .sidebar_width_fraction(0.3)
        .content(content)
        .sidebar(details)
        .build()
}
