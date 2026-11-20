// SPDX-License-Identifier: GPL-3.0-or-later

use std::cell::RefCell;
use std::rc::Rc;

use super::*;

/// Called from `display_tests`, which owns GTK's one thread.
pub(crate) fn the_data_page_shows_its_state() {
    let page = DataPage::default();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let s = seen.clone();
    page.connect_output(move |output| s.borrow_mut().push(output));
    let w = page.widgets();

    // Counting, then counted.
    assert_eq!(w.downloads.subtitle().as_deref(), Some("Counting…"));
    page.send(DataPageInput::Storage(Some(StorageUse {
        downloads: 2_500_000_000,
        cache: 4_200_000,
    })));
    assert_eq!(
        w.downloads.subtitle().as_deref(),
        Some(glib::format_size(2_500_000_000).as_str())
    );
    assert_eq!(
        w.cache.subtitle().as_deref(),
        Some(glib::format_size(4_200_000).as_str())
    );

    // Clear is read with what it clears, and unavailable while it runs.
    assert_eq!(w.clear_cache.accessible_role(), gtk::AccessibleRole::Button);
    w.clear_cache.emit_clicked();
    assert_eq!(seen.borrow().last(), Some(&DataPageOutput::ClearCache));
    page.send(DataPageInput::Clearing(true));
    assert!(!w.clear_cache.is_sensitive());
    page.send(DataPageInput::Clearing(false));
    assert!(w.clear_cache.is_sensitive());

    // Fetch All Feeds Again runs the window's action, which Refresh's
    // state governs; the resets ask the window, which confirms them.
    assert_eq!(
        w.fetch_again.action_name().as_deref(),
        Some(FETCH_ALL_AGAIN)
    );
    w.reset_preferences.emit_by_name::<()>("activated", &[]);
    w.erase.emit_by_name::<()>("activated", &[]);
    assert_eq!(
        seen.borrow()[1..],
        [DataPageOutput::ResetPreferences, DataPageOutput::EraseAll]
    );
    assert!(w.erase.has_css_class("destructive-action"));
    assert!(!w.reset_preferences.has_css_class("destructive-action"));
}
