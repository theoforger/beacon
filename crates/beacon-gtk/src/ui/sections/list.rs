// SPDX-License-Identifier: GPL-3.0-or-later

//! The page of a section with an episode list (New, Queue, Favorites and
//! Downloaded): one list view (`ui/widgets/episode_list.rs`) of the entries it is
//! given, or a status page when there are none. Its rows select through
//! the sections' shared selection, whose bar is in the content header.

use std::rc::Rc;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::glib;

use crate::navigation::Location;
use crate::ui::labels;
use crate::ui::messages::Output;
use crate::ui::models::{EpisodeItem, RowAction};
use crate::ui::selection::Selection;
use crate::ui::widgets::episode_list::{Entry, EpisodeList};
use crate::ui::widgets::episode_row::RowSetup;

/// What a section shows.
#[derive(Debug, Default)]
pub struct Listing {
    /// The list's headings, cards and rows; none shows the status page.
    pub entries: Vec<Entry>,
    /// The episodes listed, in order, for selection mode.
    pub items: Vec<EpisodeItem>,
    /// The status page's title and description.
    pub empty: (String, String),
}

#[derive(Debug)]
pub enum SectionListOutput {
    Action(Box<EpisodeItem>, RowAction),
}

mod imp {
    use std::cell::OnceCell;

    use super::*;

    #[derive(Default)]
    pub struct SectionList {
        pub parts: OnceCell<super::Parts>,
        pub output: Output<SectionListOutput>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SectionList {
        const NAME: &'static str = "BeaconSectionList";
        type Type = super::SectionList;
        type ParentType = adw::Bin;
    }

    impl ObjectImpl for SectionList {}
    impl WidgetImpl for SectionList {}
    impl BinImpl for SectionList {}
}

glib::wrapper! {
    pub struct SectionList(ObjectSubclass<imp::SectionList>)
        @extends adw::Bin, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

pub struct Parts {
    section: Location,
    selection: Selection,
    list: EpisodeList,
    stack: gtk::Stack,
    empty: adw::StatusPage,
}

impl SectionList {
    /// `section`'s page, its list named `name` for screen readers.
    pub fn new(section: Location, name: &str, selection: Selection) -> Self {
        let view: Self = glib::Object::new();
        let output = view.imp().output.clone();
        let rows = RowSetup {
            on_action: Rc::new(move |item, action| {
                output.emit(SectionListOutput::Action(Box::new(item.clone()), action));
            }),
            show_identity: true,
            selection: selection.clone(),
            selectable: true,
            actions: true,
        };
        let list = EpisodeList::new(&rows, name, None, None);
        let empty = adw::StatusPage::builder()
            .icon_name(labels::icon(section))
            .build();
        let stack = gtk::Stack::builder().vexpand(true).build();
        stack.add_named(list.widget(), Some("list"));
        stack.add_named(&empty, Some("empty"));
        stack.set_visible_child_name("empty");
        view.set_child(Some(&stack));
        let _ = view.imp().parts.set(Parts {
            section,
            selection,
            list,
            stack,
            empty,
        });
        view
    }

    pub fn connect_output(&self, receive: impl Fn(SectionListOutput) + 'static) {
        self.imp().output.connect(receive);
    }

    pub fn set(&self, listing: Listing) {
        let parts = self.imp().parts.get().expect("set when made");
        let (title, description) = listing.empty;
        parts.empty.set_title(&title);
        parts.empty.set_description(Some(&description));
        parts
            .stack
            .set_visible_child_name(if listing.entries.is_empty() {
                "empty"
            } else {
                "list"
            });
        parts.selection.set_items_for(parts.section, listing.items);
        parts.list.set(listing.entries);
    }
}
