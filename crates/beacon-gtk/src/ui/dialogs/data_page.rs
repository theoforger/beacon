// SPDX-License-Identifier: GPL-3.0-or-later

//! The Data page of Preferences: the space downloads and the cache take,
//! with Clear Cache; Fetch All Feeds Again; and Reset Preferences and
//! Erase All Data, each confirmed by the window. The page only shows
//! state; the window does the work.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::glib;

use crate::ui::messages::Output;

/// The bytes on disk, once counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StorageUse {
    pub downloads: u64,
    pub cache: u64,
}

#[derive(Debug)]
pub enum DataPageInput {
    /// The space counted, or `None` while it is being counted.
    Storage(Option<StorageUse>),
    /// Clear Cache is under way, or done.
    Clearing(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataPageOutput {
    ClearCache,
    ResetPreferences,
    EraseAll,
}

/// The window action Fetch All Feeds Again runs, unavailable while feeds
/// are being refreshed.
pub const FETCH_ALL_AGAIN: &str = "win.fetch-all-again";

mod imp {
    use std::cell::OnceCell;

    use super::*;

    #[derive(Default)]
    pub struct DataPage {
        pub widgets: OnceCell<super::Widgets>,
        pub output: Output<DataPageOutput>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for DataPage {
        const NAME: &'static str = "BeaconDataPage";
        type Type = super::DataPage;
        type ParentType = adw::PreferencesPage;
    }

    impl ObjectImpl for DataPage {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().build();
        }
    }
    impl WidgetImpl for DataPage {}
    impl PreferencesPageImpl for DataPage {}
}

glib::wrapper! {
    pub struct DataPage(ObjectSubclass<imp::DataPage>)
        @extends adw::PreferencesPage, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for DataPage {
    fn default() -> Self {
        glib::Object::new()
    }
}

pub struct Widgets {
    downloads: adw::ActionRow,
    cache: adw::ActionRow,
    clear_cache: gtk::Button,
    #[cfg_attr(not(test), expect(dead_code, reason = "its action does its work"))]
    fetch_again: adw::ButtonRow,
    reset_preferences: adw::ButtonRow,
    erase: adw::ButtonRow,
}

impl DataPage {
    fn build(&self) {
        self.set_title(&gettext("Data"));
        self.set_icon_name(Some("drive-harddisk-symbolic"));

        let downloads = adw::ActionRow::builder()
            .title(gettext("Downloads"))
            .build();
        let clear_cache = gtk::Button::builder()
            .label(gettext("_Clear"))
            .use_underline(true)
            .valign(gtk::Align::Center)
            .build();
        clear_cache.update_property(&[gtk::accessible::Property::Label(&gettext("Clear Cache"))]);
        let cache = adw::ActionRow::builder().title(gettext("Cache")).build();
        cache.add_suffix(&clear_cache);
        // Clicking the row presses its one control (Boxed Lists).
        cache.set_activatable_widget(Some(&clear_cache));
        let storage = adw::PreferencesGroup::builder()
            .title(gettext("Storage"))
            .description(gettext(
                "The cache holds cover art, which is downloaded again when needed",
            ))
            .build();
        storage.add(&downloads);
        storage.add(&cache);

        let fetch_again = adw::ButtonRow::builder()
            .title(gettext("_Fetch All Feeds Again"))
            .use_underline(true)
            .action_name(FETCH_ALL_AGAIN)
            .build();
        let feeds = adw::PreferencesGroup::builder()
            .title(gettext("Feeds"))
            .description(gettext(
                "Read every feed in full, including episodes the podcast changed \
                 without saying so",
            ))
            .build();
        feeds.add(&fetch_again);

        let reset_preferences = adw::ButtonRow::builder()
            .title(gettext("_Reset Preferences…"))
            .use_underline(true)
            .build();
        // A button row, as Boxed Lists asks for buttons in a list; Erase
        // All Data in destructive colours, since it cannot be undone.
        let erase = adw::ButtonRow::builder()
            .title(gettext("_Erase All Data…"))
            .use_underline(true)
            .build();
        // Added, not set: setting the classes drops the row's own
        // `.button` (as Log Out on the Sync page).
        erase.add_css_class("destructive-action");
        let reset = adw::PreferencesGroup::builder()
            .title(gettext("Reset"))
            .build();
        reset.add(&reset_preferences);
        reset.add(&erase);

        self.add(&storage);
        self.add(&feeds);
        self.add(&reset);

        let widgets = Widgets {
            downloads,
            cache,
            clear_cache,
            fetch_again,
            reset_preferences,
            erase,
        };
        self.connect(&widgets);
        let _ = self.imp().widgets.set(widgets);
        self.send(DataPageInput::Storage(None));
    }

    fn connect(&self, w: &Widgets) {
        let output = self.imp().output.clone();
        let emit = move |message: DataPageOutput| {
            let output = output.clone();
            move || output.emit(message)
        };
        let clear = emit(DataPageOutput::ClearCache);
        w.clear_cache.connect_clicked(move |_| clear());
        let reset = emit(DataPageOutput::ResetPreferences);
        w.reset_preferences.connect_activated(move |_| reset());
        let erase = emit(DataPageOutput::EraseAll);
        w.erase.connect_activated(move |_| erase());
    }

    fn widgets(&self) -> &Widgets {
        self.imp().widgets.get().expect("built when constructed")
    }

    pub fn connect_output(&self, receive: impl Fn(DataPageOutput) + 'static) {
        self.imp().output.connect(receive);
    }

    pub fn send(&self, input: DataPageInput) {
        let w = self.widgets();
        match input {
            DataPageInput::Storage(None) => {
                let counting = gettext("Counting…");
                w.downloads.set_subtitle(&counting);
                w.cache.set_subtitle(&counting);
            }
            DataPageInput::Storage(Some(used)) => {
                w.downloads.set_subtitle(&glib::format_size(used.downloads));
                w.cache.set_subtitle(&glib::format_size(used.cache));
            }
            DataPageInput::Clearing(clearing) => {
                w.clear_cache.set_sensitive(!clearing);
                if clearing {
                    w.cache.set_subtitle(&gettext("Clearing…"));
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "data_page_tests.rs"]
mod tests;
#[cfg(test)]
pub(crate) use tests::the_data_page_shows_its_state;
