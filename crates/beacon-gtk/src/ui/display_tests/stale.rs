// SPDX-License-Identifier: GPL-3.0-or-later

//! State that must not outlive what it was for, in real widgets.

use std::cell::RefCell;
use std::rc::Rc;

use beacon_core::model::{Season, Show};
use chrono::Utc;
use gtk::prelude::*;

use super::search::{directory_item, wait};
use super::{count, episode, first, run_until, window};
use crate::navigation::Location;
use crate::ui::add_page::{AddPage, AddPageInput, AddPageOutput};
use crate::ui::content::{Content, ContentInput};
use crate::ui::models::{SeasonItems, ShowPageData};
use crate::ui::show_page::preview_data::PREVIEW_SHOW;
use crate::ui::show_page::{PageKind, ShowPage, ShowPageInput};
use crate::ui::widgets::episode_row::EpisodeRow;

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

/// A previewed show with one season of three episodes, at `feed`.
fn preview(feed: &str) -> ShowPageData {
    ShowPageData {
        show: Show {
            id: PREVIEW_SHOW,
            feed_url: feed.parse().expect("a URL"),
            info: Default::default(),
            cover_path: None,
            subscribed_at: Utc::now(),
            last_refreshed_at: None,
        },
        prefs: Default::default(),
        seasons: Some(vec![SeasonItems {
            season: Some(Season {
                number: 1,
                name: None,
            }),
            episodes: (1..=3).map(|id| episode(id, Some(1))).collect(),
        }]),
        episodes: Vec::new(),
        all_played: false,
        to_download: Vec::new(),
        query: None,
    }
}

/// A season folded in one show's preview is not folded in the next
/// show's, though every preview stands in with the same show id.
pub(super) fn a_new_preview_starts_with_its_seasons_open() {
    let page = ShowPage::new(&gtk::ToggleButton::new(), PageKind::Preview);
    let nav = adw::NavigationView::new();
    nav.push(&page);
    let window = window(&nav);
    let rows = || count::<EpisodeRow>(page.upcast_ref());
    let show = |feed: &str| {
        page.send(ShowPageInput::Preview(Box::new(preview(feed)), None));
        page.send(ShowPageInput::PreviewLoaded(Ok(Box::new(preview(feed)))));
    };
    show("https://example.com/one.xml");
    run_until(|| rows() == 3);
    assert_eq!(rows(), 3);
    first::<gtk::Expander>(page.upcast_ref())
        .expect("season 1 has a heading")
        .set_expanded(false);
    run_until(|| rows() == 0);
    assert_eq!(rows(), 0, "folded");
    show("https://example.com/two.xml");
    run_until(|| rows() == 3);
    assert_eq!(rows(), 3, "another show's season starts open");
    window.destroy();
}
