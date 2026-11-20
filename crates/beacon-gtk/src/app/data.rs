// SPDX-License-Identifier: GPL-3.0-or-later

//! What the Data page of Preferences asks for: counting the space taken,
//! Clear Cache, Fetch All Feeds Again, Reset Preferences and Erase All
//! Data, which closes Beacon and starts it again empty.

use std::path::PathBuf;

use adw::prelude::*;
use beacon_core::services::storage;
use gettextrs::gettext;
use gtk::{gio, glib};

use super::library::Parts;
use super::{App, AppCommand, AppMsg, toast};
use crate::ui::content::ContentInput;
use crate::ui::dialogs::confirm;
use crate::ui::dialogs::data_page::{DataPage, DataPageInput, DataPageOutput, StorageUse};
use crate::ui::player_bar::PlayerBarInput;

/// Where the library and the downloads are kept.
pub(super) fn data_dir() -> PathBuf {
    glib::user_data_dir().join("beacon")
}

/// Where covers and the directory's artwork are kept.
pub(super) fn cache_dir() -> PathBuf {
    glib::user_cache_dir().join("beacon")
}

/// The settings Reset Preferences puts back: what the user chose, not
/// what Beacon remembers for them (the window's size, the last episode
/// and the list it came from).
pub(super) const PREFERENCE_KEYS: &[&str] = &[
    "new-filter",
    "new-sort",
    "new-downloaded",
    "volume",
    "playback-rate",
    "refresh-on-startup",
    "delete-old-downloads",
    "delete-after-days",
    "delete-only-played",
    "directory-country",
];

/// At start, before the library opens: carry out an Erase All Data asked
/// for before the last close, settings included. Returns whether it did.
pub(super) fn erase_if_pending(settings: &gio::Settings) -> bool {
    match storage::erase_if_pending(&data_dir(), &cache_dir()) {
        Ok(false) => false,
        Ok(true) => {
            if let Some(schema) = settings.settings_schema() {
                for key in schema.list_keys() {
                    settings.reset(&key);
                }
            }
            tracing::info!("erased all data, as asked");
            true
        }
        Err(err) => {
            tracing::error!("could not erase all data: {err}");
            false
        }
    }
}

/// Whether the last close asked for Beacon to start again, emptied.
pub fn relaunch_wanted() -> bool {
    storage::erase_pending(&data_dir())
}

impl App {
    pub(super) fn data_page(&mut self) -> DataPage {
        let page = DataPage::default();
        let sender = self.sender.clone();
        page.connect_output(move |output| sender.input(AppMsg::Data(output)));
        self.data_page.set(Some(&page));
        self.count_storage();
        page
    }

    fn count_storage(&self) {
        if let Some(page) = self.data_page.upgrade() {
            page.send(DataPageInput::Storage(None));
        }
        self.sender.spawn_blocking(|| {
            AppCommand::StorageCounted(StorageUse {
                downloads: storage::dir_size(&data_dir().join("downloads")),
                cache: storage::dir_size(&cache_dir()),
            })
        });
    }

    pub(super) fn storage_counted(&self, used: StorageUse) {
        if let Some(page) = self.data_page.upgrade() {
            page.send(DataPageInput::Storage(Some(used)));
        }
    }

    pub(super) fn data_output(&mut self, output: DataPageOutput) {
        let Some(page) = self.data_page.upgrade() else {
            return;
        };
        match output {
            DataPageOutput::ClearCache => self.clear_cache(),
            DataPageOutput::ResetPreferences => {
                let sender = self.sender.clone();
                confirm::dialog(
                    &gettext("Reset Preferences?"),
                    &gettext(
                        "Every preference goes back to its default, as do the filters and \
                         order of New and of each podcast. Subscriptions and episodes are \
                         kept",
                    ),
                    &gettext("_Reset"),
                    adw::ResponseAppearance::Destructive,
                    move || sender.input(AppMsg::ResetPreferences),
                )
                .present(Some(&page));
            }
            DataPageOutput::EraseAll => {
                let sender = self.sender.clone();
                confirm::dialog(
                    &gettext("Erase All Data?"),
                    &gettext(
                        "Every subscription, download, played episode and preference is \
                         deleted, and Beacon logs out of sync. Beacon then starts again, \
                         empty. Export your subscriptions first to keep them",
                    ),
                    &gettext("_Erase"),
                    adw::ResponseAppearance::Destructive,
                    move || sender.input(AppMsg::EraseAll),
                )
                .present(Some(&page));
            }
        }
    }

    /// Empty the cache folder, then fetch the shows' covers again, so the
    /// grid does not stay blank. Episode covers come back when shown.
    fn clear_cache(&mut self) {
        if let Some(page) = self.data_page.upgrade() {
            page.send(DataPageInput::Clearing(true));
        }
        let library = self.library.clone();
        self.sender.spawn(async move {
            let emptied = tokio::task::spawn_blocking(|| storage::empty_dir(&cache_dir()))
                .await
                .unwrap_or_else(|err| Err(std::io::Error::other(err)));
            if emptied.is_ok()
                && let Some(library) = library
                && let Err(err) = library.recache_covers().await
            {
                tracing::warn!("could not fetch the covers again: {err}");
            }
            AppCommand::CacheCleared(emptied)
        });
    }

    pub(super) fn cache_cleared(&mut self, result: std::io::Result<()>) {
        if let Some(page) = self.data_page.upgrade() {
            page.send(DataPageInput::Clearing(false));
        }
        crate::ui::widgets::cover_cache::clear();
        match result {
            Ok(()) => toast(&self.widgets.toasts, &gettext("Cache cleared")),
            Err(err) => {
                tracing::error!("could not clear the cache: {err}");
                toast(&self.widgets.toasts, &gettext("Could not clear the cache"));
            }
        }
        self.reload(Parts::ALL);
        self.count_storage();
    }

    /// Fetch All Feeds Again: forget what each feed said identified its
    /// last copy, then refresh, which reads every feed in full.
    pub(super) fn fetch_all_again(&mut self) {
        let Some(library) = self.library.clone() else {
            return;
        };
        if !self.refresh.is_enabled() {
            return;
        }
        self.refresh.set_enabled(false);
        self.content.send(ContentInput::Refreshing(true));
        self.sender.spawn(async move {
            let result = match library.with_store(|store| store.forget_feed_validators()) {
                Ok(()) => library.refresh_all().await,
                Err(err) => Err(err),
            };
            AppCommand::Refreshed(result, false)
        });
    }

    /// Reset Preferences, confirmed: the settings the user chose, and
    /// every show's filters, back to their defaults; the player follows.
    pub(super) fn reset_preferences(&mut self) {
        for key in PREFERENCE_KEYS {
            self.settings.reset(key);
        }
        let volume = self.settings.double("volume");
        let rate = beacon_core::playback::nearest_rate(self.settings.double("playback-rate"));
        if let Some(player) = &self.player {
            player.set_volume(volume);
            player.set_rate(rate);
        }
        self.bar.send(PlayerBarInput::Volume(volume));
        self.bar.send(PlayerBarInput::Rate(rate));
        self.job(Parts::ALL, false, |store| store.reset_show_prefs());
        toast(&self.widgets.toasts, &gettext("Preferences reset"));
    }

    /// Erase All Data, confirmed: log out of sync, ask the next start to
    /// erase everything, then close; `main` starts Beacon again.
    pub(super) fn erase_all(&mut self) {
        let signed_out = self.sign_out_for_erase();
        self.sender.spawn(async move {
            signed_out.await;
            AppCommand::EraseReady(storage::request_erase(&data_dir()))
        });
    }

    pub(super) fn erase_ready(&mut self, result: std::io::Result<()>) {
        match result {
            Ok(()) => {
                if let Some(app) = gio::Application::default() {
                    app.activate_action("quit", None);
                }
            }
            Err(err) => {
                tracing::error!("could not ask for the data to be erased: {err}");
                toast(&self.widgets.toasts, &gettext("Could not erase the data"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PREFERENCE_KEYS;

    const SCHEMA: &str = include_str!("../../../../data/com.theoforger.Beacon.gschema.xml");

    fn schema_keys() -> Vec<&'static str> {
        SCHEMA
            .split("<key name=\"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .collect()
    }

    /// Resetting a key the schema lacks aborts the app.
    #[test]
    fn reset_preferences_resets_only_keys_there_are() {
        let keys = schema_keys();
        for key in PREFERENCE_KEYS {
            assert!(keys.contains(key), "{key} is not in the schema");
        }
    }

    /// A key added later is either a preference, reset with the rest, or
    /// state Beacon remembers, kept: decided here, not by forgetting.
    #[test]
    fn every_key_is_a_preference_or_kept_state() {
        const KEPT: &[&str] = &[
            "window-width",
            "window-height",
            "is-maximized",
            "play-source",
            "last-episode",
        ];
        for key in schema_keys() {
            assert!(
                PREFERENCE_KEYS.contains(&key) != KEPT.contains(&key),
                "{key} must be in exactly one list"
            );
        }
    }
}
