// SPDX-License-Identifier: GPL-3.0-or-later

//! State that must not outlive what it was for, in real widgets.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;

use super::search::{directory_item, wait};
use super::{first, run_until, window};
use crate::navigation::Location;
use crate::ui::add_page::{AddPage, AddPageInput, AddPageOutput};
use crate::ui::content::{Content, ContentInput};

/// Words searched, then a feed address pasted over them, then the same
/// words pasted again: the page searches them again (or shows their
/// results), it does not sit on the start page with Search doing nothing.
pub(super) fn the_add_page_searches_words_again_after_a_feed() {
    let add = AddPage::default();
    let searches: Rc<RefCell<Vec<String>>> = Rc::default();
    let seen = searches.clone();
    add.connect_output(move |output| {
        if let AddPageOutput::Search(words) = output {
            seen.borrow_mut().push(words);
        }
    });
    let nav = adw::NavigationView::new();
    nav.push(&add);
    let window = window(&nav);
    // Select all and paste, as a person replaces the field's text: one
    // change, never empty on the way. Then no waiting out the field's
    // search delay.
    let text = first::<gtk::Text>(add.upcast_ref()).expect("the field's text");
    let paste = |words: &str| {
        text.display().clipboard().set_text(words);
        text.select_region(0, -1);
        text.emit_by_name::<()>("paste-clipboard", &[]);
        run_until(|| text.text() == words);
        add.send(AddPageInput::TextChanged);
    };
    add.type_text("the long signal");
    add.send(AddPageInput::TextChanged);
    assert!(add.press_search());
    add.send(AddPageInput::Results(
        "the long signal".into(),
        Ok(vec![directory_item("The Long Signal")]),
    ));
    assert_eq!(add.showing().0, "results");
    paste("https://example.com/feed.xml");
    assert_eq!(add.showing().0, "feed");
    paste("the long signal");
    add.press_search();
    let showing = add.showing().0;
    assert!(
        showing == "results" || (showing == "searching" && searches.borrow().len() == 2),
        "the same words again show something, not {showing:?}"
    );
    window.destroy();
}

/// In New's selection mode, leaving for a deeper page and coming back
/// leaves typing to the selection: it does not open the search bar.
pub(super) fn back_from_a_deeper_page_keeps_selection_mode_from_search() {
    let content = Content::default();
    let window = window(&content);
    content.send(ContentInput::ShowSection(Location::New));
    let bar = first::<gtk::SearchBar>(content.upcast_ref()).expect("a search bar");
    content.selection().set_active(true);
    assert!(bar.key_capture_widget().is_none());
    content.send(ContentInput::OpenAdd);
    wait(400);
    assert!(content.widgets().go_back());
    wait(500);
    assert!(
        bar.key_capture_widget().is_none(),
        "typing in selection mode does not open the search bar"
    );
    content.selection().set_active(false);
    assert!(
        bar.key_capture_widget().is_some(),
        "out of it, typing searches"
    );
    window.destroy();
}
