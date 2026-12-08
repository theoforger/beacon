# Architecture

The target design, then what is built so far. Rules for working in this structure are in `CLAUDE.md`.

## Target layout

A Cargo workspace with two crates. The core crate has no GTK dependency, which keeps the boundary between interface and logic honest and lets most tests run without a display.

```text
beacon/
  Cargo.toml                workspace
  meson.build               top-level build, i18n, installs data files
  CLAUDE.md
  MILESTONES.md
  build-aux/                Flatpak manifest, generated cargo sources, scripts
  data/                     .desktop, metainfo, icons, gschema, gresource, style.css
  po/                       POTFILES.in, LINGUAS, .pot, translations
  docs/
    design/                 exported mockup
    specs/                  feature specs (OPML, Add page and iTunes, auto-delete, sync)
    hig-checklist.md
    hig-reviews/            HIG gate reports
    decisions.md            every crate and custom-widget choice
    architecture.md
    testing.md
  crates/
    beacon-core/            no GTK
      src/model/            domain types: Show, Episode, Season, filters and sort order
      src/store/            SQLite, migrations/, queries
      src/services/         feeds, itunes, downloads, cleanup, opml
      src/sync/             gpodder payloads, SyncBackend, nextcloud-gpodder, keyring, SyncService
    beacon-gtk/             the app
      src/main.rs, app/     window, sections, breakpoints, background work
      src/app/loaders/      view models read from the store
      src/ui/               sidebar, content pane, details pane, player bar, view models
      src/ui/sections/      Shows grid, the episode-list sections, search results
      src/ui/show_page/     podcast page and preview: hero, search, header title
      src/ui/add_page/      Add page and directory results
      src/ui/widgets/       episode row and list, covers, filter button, selection bar
      src/ui/dialogs/       preferences, about, confirmation alert, opml import and export
      src/player/           GstPlay wrapper, MPRIS
  tests/fixtures/           sample feeds (seasons, chapters), OPML files
```

## Components and services

`App` owns the window and switches sections; deeper pages live in the content pane's `AdwNavigationView`. `Sidebar`, `Content`, `DetailsPane`, `PlayerBar` and the section views are GObject subclasses of stock widgets, written with gtk4-rs and libadwaita-rs directly (no relm4 since 2026-11-09): each takes a typed input enum through `send`, handled one at a time through a queue (`ui/messages.rs`), and reports a typed output enum to a callback its owner connects. The window (`app/object.rs`) holds `App` and handles its messages and background results in order from one channel (`app/sender.rs`). Services run on the app's tokio runtime, their results sent back to the window: `Store` (SQLite), `FeedService`, `PlayerService` (wraps GstPlay and publishes state), `DownloadService`, `OpmlService` and `SyncService` (nextcloud-gpodder, M6; `docs/specs/sync.md`). Views never talk to the network or database directly; they send messages and render state.

## Widget map

Map every mockup element to a stock libadwaita widget first. A custom widget needs an entry in `docs/decisions.md`. All widgets below exist in the GNOME 51 runtime (libadwaita 1.10) and are bound by libadwaita-rs 0.9.

| Mockup element | Widget | Notes |
| --- | --- | --- |
| Window and three columns | `AdwApplicationWindow`, `AdwNavigationSplitView` for sidebar and content, `AdwOverlaySplitView` for the details pane | An `AdwBreakpoint` at 760sp collapses to pages |
| Header bars | `AdwHeaderBar` in an `AdwToolbarView` | Sidebar header and content header are separate bars |
| Sidebar | `AdwSidebar` | |
| Empty states | `AdwStatusPage` | Suggested pill button for Search Online |
| Search | `GtkSearchBar` with `GtkSearchEntry`, toggled from the header | Ctrl+F |
| Episode lists | A one-column `GtkGridView` (read as a list) over a `gio::ListStore` | Hundreds of rows; the HIG limits boxed lists to small ones; a list view keeps 200 rows, too many to restyle when the narrow layout moves the page |
| Row menu and sort menu | `GMenu` in a `GtkPopoverMenu` or `GtkMenuButton` | Radio items for sort |
| Cover art | `GtkPicture` with rounded CSS | Disk cache for downloaded covers |
| Category tiles | `GtkFlowBox` of styled buttons | The one place a custom style is expected; only if a category source exists (see `docs/specs/add-and-itunes.md`) |
| Player bar | A bottom bar in the content `AdwToolbarView` | Seek is a `GtkScale` |
| Main menu items | `AdwPreferencesDialog`, `AdwShortcutsDialog`, `AdwAboutDialog` | |
| Feedback | `AdwToastOverlay` | Import results, errors |

## Built so far

### Crates

- `beacon-core`: model, store and services (feeds, iTunes, downloads, cleanup, OPML, sync).
- `beacon-gtk`: the app (binary `beacon`). Depends on `beacon-core`, never the reverse.

### M0

- `main.rs`: logging, gettext, GResource registration, `AdwApplication`, `app.quit` (Ctrl+Q), `window.close` (Ctrl+W).
- `app/`: `App`, held by the window, an `AdwApplicationWindow` subclass (`app/object.rs`), holding an `AdwNavigationSplitView` (sidebar and content, each an `AdwToolbarView` with its own `AdwHeaderBar`). An `AdwBreakpoint` at 760sp collapses the split view. The window size is saved in GSettings.
- `ui/dialogs/about.rs`: `AdwAboutDialog`. `ui/dialogs/confirm.rs`: the `AdwAlertDialog` every confirmation uses (Cancel, which Escape chooses, and the action; a suggested action is the default, a destructive one has none).
- `data/shortcuts-dialog.ui`: loaded automatically by `AdwApplication`, which also provides `app.shortcuts` (Ctrl+?).
- `data/style.css`: loaded automatically from the resource base path `/com/theoforger/Beacon/`.

### M1

- `model/`: `Show` and `Episode` (database identity plus the listener's state) wrap `ShowInfo` and `EpisodeInfo` (what the feed says). Also `Season`, `Enclosure`, `Chapter`, `ParsedFeed`.
- `store/`: `Store` over SQLite. Migrations in `store/migrations/`, applied in order by `store::migrate` and counted in `PRAGMA user_version`. Tables `shows`, `episodes` (unique on show and GUID, with the listener's state columns), `chapters`, `queue`, plus FTS5 tables `shows_fts` and `episodes_fts` kept in sync by triggers. `sync_episodes` inserts new episodes and updates metadata of known ones in one transaction, never touching state.
- `services/feeds/`: `FeedClient` fetches; `parse_feed` reads RSS 2.0 with the iTunes, Podcasting 2.0 and Podlove Simple Chapters namespaces (`rss` crate). `time.rs` parses durations and loose `<pubDate>` values.
- `services/covers.rs`: `CoverCache` keyed by the SHA-256 of the image URL; writes through a `.part` file of each write's own.
- `services/mod.rs`: the HTTP clients, `read_body` (every answer read into memory comes through it, up to a size limit) and `web_url` (the only addresses read from a feed are `http` and `https`).
- `services/library.rs`: `Library` ties them together. `subscribe` and `refresh` fetch without holding the store lock, then write. Time comes from an injected `Clock`.
- Errors: `FeedError`, `StoreError`, `CoverError`, `LibraryError` (`error.rs`).

### M2

- `navigation.rs`: `Location`, the five sections, and which of them offer Refresh. Deeper pages are not modelled here: the content pane's `AdwNavigationView` owns them.
- `app.rs`: an outer `AdwToolbarView` holds the player bar as its bottom bar, so it spans the full width. Its content is an `AdwOverlaySplitView` (details pane at the end) around an `AdwNavigationSplitView` (sidebar and content). One `AdwBreakpoint` at 760sp collapses both, makes the details pane full width with its own Back, hides the details toggle, and switches the sidebars to page mode. `App` passes section changes from the sidebar to the content pane and the window title.
- `ui/sidebar.rs`: header with Add Podcast and the main menu (Refresh Feeds, Import, Export; Preferences, Keyboard Shortcuts, About), and the library `AdwSidebar` with count badges.
- `ui/content.rs`: an `AdwNavigationView`. The root page holds the section: header (Refresh Feeds in Shows and New, Search toggle, details toggle), a `GtkSearchBar` (toggle, Ctrl+F, type to search while the root page shows) and a `GtkStack` with one empty state per section. Deeper pages (Add now, podcast pages in M3) are pushed over the current section with their own header, which gets Back automatically; each has a details toggle that follows the root page's. Choosing a section replaces any deeper pages without a slide.
- `ui/details_pane.rs`, `ui/player_bar.rs`: placeholders for M4 (now `ui/details_pane/` and `ui/player_bar/`).
- Actions: `win.about`, `win.search` (Ctrl+F), `win.back` (Alt+Left, Back key), `win.refresh` (Ctrl+R, F5), `win.details` (F9), `win.preferences` (Ctrl+,), `win.play-pause` (Ctrl+Space). Ctrl+Left, Ctrl+Right and Shift+Ctrl+Right (Back 10 Seconds, Forward 30 Seconds, Next Episode) are a capture-phase `GtkShortcutController` on the window, not app accelerators, so text fields keep them. `main.rs` holds the accelerators in one table, and a test checks each is listed in `shortcuts-dialog.ui`. `win.import` and `win.export` are referenced but not registered yet, which leaves their menu items insensitive until M8.

### M3

- Core: `browse.rs` (recency groups, season groups, sorting), the "new" rule on `EpisodeState`, `EpisodeFilter`, `SortOrder`, `ShowPrefs`, `LibraryCounts`; `store/state.rs` (played, seen, favourites, queue, page preferences, unsubscribe) and `store/views.rs` (counts, new counts, recent episodes); migration 002; `text.rs`; `Library::open` and `refresh_all`.
- `app/`: `mod.rs` holds the window, its actions (`win.refresh` added, Ctrl+R and F5) and an `AdwToastOverlay`; `library.rs` reloads every view from the store after each change, applies row actions, runs subscribe and refresh in the background (`app/sender.rs`), and confirms unsubscribing with an `AdwAlertDialog`; `window.rs` holds the narrow breakpoint and window size.
- `ui/models.rs`: view models (`EpisodeItem`, `ShowCard`, `ShowPageData`) and their loaders; views never read the store.
- `ui/content.rs` hosts `ShowsGrid` (a `GtkGridView`), `NewView` (a heading and a card of episodes per recency group) and the deeper pages `ShowPage` (the hero, then a card per season under a `GtkExpander` heading, or one card) and `AddPage`. `ui/widgets/episode_list.rs` is each page's one recycling list (a one-column `GtkGridView`), holding the header, headings and episodes so that only the rows on screen exist, and changing only the entries that changed (2026-11-08; until then a `GtkListBox` per group, filled at idle priority).
- `ui/widgets/page_filters.rs`: the filter button (sort, played, downloaded, Reset Sort and Filters, the accent dot), which owns its `filter.*` actions; used by podcast pages and New.
- `ui/widgets/episode_row.rs` (its menu built when opened), `ui/widgets/covers.rs` (square covers, fixed-size or filling a grid column, art cropped to the square), `ui/widgets/smooth_texture.rs` (draws covers with a trilinear filter), `ui/format.rs` (subtitles, lengths, dates, headers), `ui/errors.rs` (a translated message per error variant).

### M4

- Core: `playback.rs` (resume, skips, speeds, saving, the sleep timer and fade, the current chapter); `Store::set_position` and `Store::finish`; `PlaybackError`.
- `player/`: `Player`, a `GstPlay` wrapper reporting `PlayerEvent`s (state, position, duration, end, error) on the main loop, with a second `GstPlay` that preloads the next episode; `player/tests.rs` plays a local file to a silent sink, and plays a preloaded one.
- Queue: `beacon_core::queue` (what follows the playing episode, reordering), `app/loaders/queue.rs` (reads the queue and the source list in its view's order), `ui/queue_view.rs` (the Queue section), `ui/episodes_view.rs` (Favorites and Downloaded), `ui/content/lists.rs` (the list sections, their shared selection and Clear), `app/` (remembers the source list, auto-continues, preloads).
- `app/playback/`: `mod.rs` starts the player with the remembered volume and speed, plays a row's episode (or pauses and resumes it) and saves the position on close; `events.rs` handles what the player reports (saving the position while playing and on pause, marking finished episodes played); `now_playing.rs` is the playing episode's state; `restore.rs` puts the last episode back at launch; `prefetch.rs` preloads the next episode on a connection that is not metered.
- After review: `text::markup` (description HTML to Pango markup); the podcast page header in the mockup's layout, with More Options in the page's header bar; episode lists paged, rebinding only changed rows (list views since 2026-11-08).
- `ui/player_bar/`: the player bar (now playing, Chapters, transport, seek, speed, sleep timer, volume): `mod.rs` renders state and sends typed outputs, `build.rs` makes its widgets, `chapters.rs` the Chapters popover and the seek bar's chapter ticks (Favourite until 2026-11-08); `app/controls.rs` acts on them (seeking, speed and volume remembered, the sleep timer's fade, Next Episode, opening details). `ui/widgets/chapter_list.rs` makes chapter rows for the popover and the details pane. Rows show Pause for the playing episode through `episode_row::show_playing`.
- `ui/details_pane/`: `mod.rs` renders the episode, the play state and the current chapter, and sends typed outputs (an action, open the show, play from a chapter); `build.rs` makes its widgets, with More Options beside Play. `ui/episode_actions.rs` is the episode's actions as a menu section and an action group, shared by a row's menu and More Options. Core: `services/feeds/chapters.rs` reads JSON chapters files; `Library::chapters` fetches them once and keeps them.
- Selection mode: `ui/selection.rs` (a page's selected episodes, shared by its rows and bar), `ui/widgets/selection_bar.rs` (Select button, selection header, action bar, Ctrl+A and Escape), `ui/widgets/episode_row/selecting.rs` (check box, hover, secondary click, long press). Rows get a `RowSetup` (actions, show identity, selection). Core: `EpisodeChange` and `Store::change_episodes`.
- MPRIS: `player/mpris.rs` (the `mpris-server` player on the main loop, reporting `MediaControl`s), `app/media.rs` (keeps it told what plays and acts on what it asks, as the player bar's controls do). Core: `playback::seek_by` and `seek_to`.
- Narrow player (2026-11-07): `app/window.rs` builds an `AdwBottomSheet` around a toolbar view and the main view, and the narrow breakpoint moves only the player bar from the toolbar into the sheet (an `AdwMultiLayoutView` until 2026-11-08, which moved the whole main view); `ui/player_bar/compact.rs` holds the slim bar and the sheet's header, and `PlayerBarWidgets::set_sheet` lays the player out as the sheet's column.
- Sweep (2026-11-04): `app/library.rs` keeps background loading (`Parts`, `load`, `job`, `reload`, `loaded`); what the views ask for (row actions, opening and leaving shows, subscribing, refreshing) moved to `app/actions.rs`. `Library::refresh_all` fetches up to four feeds at once.

### M5

- Queue reordering: `beacon_core::queue::{step, drop_index}`, `Store::{step_queued, drop_queued}`; `ui/widgets/episode_row/reorder.rs` (the drag handle, Move Up and Move Down), `ui/widgets/queue_card.rs` (the Next in Queue card, an `Entry::QueueCard` of the Queue's list, which lays out and drags its own rows).
- Downloads: `services/downloads.rs` (`Downloader` writes `ID.part` and resumes it with a range request; `Progress` is shared with the UI and cancels), `Library::download` (three at a time) and `Library::delete_downloads`, `services::download_client` (no limit on a whole request); `DownloadError`. `app/downloads.rs` starts, cancels and finishes them and publishes their progress every 250ms to `ui/downloads.rs`, which rows (`episode_row/downloading.rs`, a progress bar) and menus (`episode_actions.rs`: Download, Cancel Download, Delete Download) read. Selection mode's Download (`selection_bar::Bulk`) and a podcast page's Download All Episodes (confirmed) start several.
- Auto-delete: `services/cleanup.rs` (`CleanupPolicy::expired`), `Library::clean_downloads` (never queued episodes, nor those kept); `app/downloads.rs` runs it at startup, once a day and when Preferences closes. `ui/dialogs/preferences.rs`: the Preferences dialog's Downloads group, bound to `delete-old-downloads`, `delete-after-days` and `delete-only-played`.

### M6

- Sync, core: `sync/mod.rs` (the gpodder payloads: `SubscriptionChanges`, `EpisodeAction`, times with or without a zone, -1 for unset; the `SyncBackend` trait), `sync/nextcloud.rs` (`NextcloudBackend`; `server_url`; Login Flow v2 with `start_browser_login` and `wait_for_browser_login`; `log_in_with_password`; `revoke`), `sync/keyring.rs` (the app password through `oo7`), `sync/service.rs` (`SyncService::sync`, one at a time: subscriptions, episode actions, push, clear); `SyncError`. Storage: migration `004_sync.sql` (`sync_account`, `sync_guard`, `sync_shows`, `sync_episodes`, and the triggers that record local changes), `007_sync_seq.sql` (the counter that numbers pending changes), `008_sync_sent.sql` (pushed actions, to know their echo), `009_sync_login.sql` (a number for each login, so a sync from an earlier one changes nothing), `store/sync.rs` (`Store::quietly`, the account, the first-sync snapshot `record_library`, `pending_*`, `finish_sync`, `apply_play` with the merge rules); `Library::subscribe_from_server`.
- Sync, app: `app/sync/mod.rs` (the account and its backend, `request_sync`, `schedule_sync`, the sync on closing), `app/sync/triggers.rs` (the 15-minute sync, and the one when the network comes back), `app/sync/login.rs` (the page's requests: logging in through the browser, with `GtkUriLauncher`, or a password; Log Out; the Sync switch). Syncs run after refreshes, after subscribing (and a second after unsubscribing), 30 seconds after playback pauses or stops, on Sync Now and when the window closes. `ui/dialogs/sync_page.rs`: the Sync page of Preferences (`SyncView` in, `SyncPageOutput` out), with Sync Everything Again (`Store::reset_sync`: the next sync is a first one, under a new login number so a sync still running stops).
- Data page: `ui/dialogs/data_page.rs`, the Data page of Preferences (`DataPageInput` in, `DataPageOutput` out): the space downloads and the cache take, Clear Cache, Fetch All Feeds Again (the window action `fetch-all-again`, available when Refresh is), Reset Preferences and Erase All Data. `app/data.rs` does the work: `services/storage.rs` counts and empties folders, `Library::recache_covers` brings the shows' covers back, `Store::forget_feed_validators` and `Store::reset_show_prefs`. Erase All Data signs out of sync (revoking the app password), leaves a marker in the data folder and quits; `main` then replaces the process with a new Beacon (`exec`), which erases the data and cache folders and resets every setting before the library opens.

### M7

- Core: `services/itunes/` (`ItunesClient`: `search` and `lookup` with a day's cache and the 20-a-minute `RateLimiter`; `parse_results`, `search_url`, `lookup_url`, `apple_podcasts_id`, `country_from_locale`, `resolve_country`, `STOREFRONTS`, `empty_artwork_dir`); `ItunesError`. `Store::search_shows`, `search_episodes` and `search_show_episodes` (every word a prefix, ranked by `bm25`). `Library::preview` and `subscribe_preview` (`FeedPreview`).
- Search, each of its own page (2026-11-11): `app/loaders/search.rs` (`SearchResults` of one section: Shows' cards, or a section's episodes filtered in its order), `ui/sections/search_view.rs` (shows tiles or the episodes' card; No Results Found, with Search Online in Shows only), `ui/content/search.rs` (the root page's query, title and per-section placeholder), `ui/show_page/search.rs` (a podcast page's bar, which typing opens), `ui/show_page/title.rs` (the page's header title, shown once the hero's has scrolled away). `app/library.rs` loads the section's list and filters it as a `Parts::search` job, and a podcast page narrowed by `show_page(…, query)`.
- Add and preview: `ui/add_page/` (`mod.rs` the states and requests, `build.rs` the widgets, `typed.rs` what the field holds), `ui/add_page/directory_row.rs` (a result's `AdwActionRow`), `ui/show_page/` (the podcast page, also a show's preview: `mod.rs` the page and its messages, `build.rs` its widgets, `preview.rs` what only a preview does, `menu.rs` More Options), `ui/show_page/preview_data.rs` (a preview's page data from the directory, then from the feed), `ui/content/directory.rs` (the Add page's and the preview's routing), `app/directory.rs` (searches, lookups, thumbnails into the scratch cache, previews and subscribing from one). Preferences' Podcast Directory group (`directory-country`).
- The content pane's messages moved to `ui/content/messages.rs` and its pages' outputs to `ui/content/routes.rs`.
- CI: `.github/workflows/itunes-live.yml`, a scheduled check of the live API (`tests/live_itunes.rs`) that cannot block merges.

### M8

- Core: `services/opml.rs` (`parse`, which flattens nested outlines and reads attribute names in any letter case; `normalise`; `plan`, which leaves out repeats and feeds already subscribed to; `write`, OPML 2.0), with `quick-xml`; `OpmlError`. `Library::read_opml`, `preview_feeds` (each feed's preview, four at a time, reported as each finishes), `import` (`ToImport`: from a preview, or by address; four at a time), `shows` and `export_opml` (the chosen shows).
- `app/opml/`: `win.import` and `win.export` (the main menu's Import and Export Subscriptions; Export only with shows). `import.rs`: the Import dialog, the file read (chosen through `GtkFileDialog` or dropped), the previews loading (stopped when the dialog closes; a generation tells one file's from another's), and the import under way: Shows shown, its progress in the content's refresh bar (`ContentInput::ImportProgress`, `RefreshBar::set_import`), a toast at the end. `mod.rs`: the messages, the Export dialog and the save dialog.
- `ui/widgets/feed_picker.rs`: the list to choose podcasts from (check box, cover, title, feed address; Select All or Select None). `ui/dialogs/import.rs`: the Import dialog, a drop box with Choose File… (a `GtkDropTarget`) then the list, with Cancel, Import and one loading bar; the import's wording. `ui/dialogs/export.rs`: the Export dialog, the list with Cancel and Export….
- Fixtures: `tests/fixtures/opml/`, files as GNOME Podcasts, AntennaPod, gPodder and Pocket Casts write them, an edge-case file and a damaged one; `crates/beacon-core/tests/opml.rs` imports each, exports and imports again.

### Cleanup (2026-11-14)

- `app/loaders/`: reading view models from the store (`mod.rs`: shows, New, podcast pages, Favorites, Downloaded, one episode; `queue.rs`: the Queue and what plays next; `search.rs`: a section's search), moved out of `ui/` so the UI layer reads nothing. The types stay in `ui/models.rs`, `QueueData` and `SearchResults` included.
- `ui/sections/`: `list.rs` (`SectionList`, the one page widget of New, Queue, Favorites and Downloaded, given a `Listing`: entries, the items selection mode works on, and the empty state's text), with `new.rs`, `queue.rs` and `episodes.rs` working out each section's `Listing`; replaces `NewView`, `QueueView` and `EpisodesView`. Also `shows_grid.rs` and `search_view.rs`.
- `ui/show_page/` gained `hero.rs`, `search.rs`, `title.rs` and `preview_data.rs`; `ui/add_page/` gained `directory_row.rs`; `ui/widgets/` gained the episode and chapter lists, covers and their cache, the play button, the filter button, the selection bar and the feed picker.
- `ui/dialogs/confirm.rs`: the alert every confirmation uses.
- `Library::refresh_all` returns `Result<RefreshSummary, StoreError>`; a library that cannot be read is a store error, not a failed show.
- Performance sweep (2026-11-14; `docs/decisions.md`): migrations 005 (partial indexes for the counts, Favorites and Downloaded) and 006 (each feed's `ETag` and `Last-Modified`); `FeedClient::fetch_changed` and `Library::refresh` skip a feed the server says has not changed; the store keeps its statements compiled; `shows_grid.rs` replaces only changed tiles.
