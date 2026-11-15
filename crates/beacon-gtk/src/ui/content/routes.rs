// SPDX-License-Identifier: GPL-3.0-or-later

//! Where the content pane's pages send their requests: to the window as
//! `ContentOutput`, or back to the pane.

use beacon_core::queue::Source;

use super::{ContentInput, ContentOutput, SearchScope};
use crate::navigation::Location;
use crate::ui::messages::Output;
use crate::ui::sections::search_view::SearchViewOutput;
use crate::ui::show_page::ShowPageOutput;

/// The search results' requests: rows and shows as everywhere else; a
/// row's episode plays on into the rest of the section's list, as it
/// would from the list itself (the Queue's keep what played before).
pub(super) fn search_output(
    output: &Output<ContentOutput>,
    input: &impl Fn(ContentInput),
    message: SearchViewOutput,
) {
    match message {
        SearchViewOutput::Action(item, action, section) => {
            let source = match section {
                Location::New => Some(Source::New),
                Location::Favorites => Some(Source::Favorites),
                Location::Downloaded => Some(Source::Downloaded),
                Location::Queue => None,
                Location::Shows => Some(Source::Show(item.episode.show_id)),
            };
            output.emit(ContentOutput::Action(item, action, source));
        }
        SearchViewOutput::OpenShow(id) => output.emit(ContentOutput::OpenShow(id)),
        SearchViewOutput::SearchOnline(query) => input(ContentInput::SearchOnline(query)),
    }
}

/// A podcast page's requests. A row's episode plays on into the rest of
/// its show.
pub(super) fn show_page_output(output: &Output<ContentOutput>, message: ShowPageOutput) {
    output.emit(match message {
        ShowPageOutput::Action(item, action) => {
            let source = Source::Show(item.episode.show_id);
            ContentOutput::Action(item, action, Some(source))
        }
        ShowPageOutput::PrefsChanged(id, prefs) => ContentOutput::ShowPrefsChanged(id, prefs),
        ShowPageOutput::MarkAll(id, played) => ContentOutput::MarkAll(id, played),
        ShowPageOutput::Unsubscribe(id) => ContentOutput::Unsubscribe(id),
        ShowPageOutput::FeedAddressCopied => ContentOutput::FeedAddressCopied,
        ShowPageOutput::Change(ids, change) => ContentOutput::Change(ids, change),
        ShowPageOutput::DownloadAll(ids) => ContentOutput::DownloadAll(ids),
        ShowPageOutput::Subscribe(url) => ContentOutput::Subscribe(url),
        ShowPageOutput::Search(show, query) => {
            ContentOutput::Search(SearchScope::Show(show), query)
        }
    });
}
