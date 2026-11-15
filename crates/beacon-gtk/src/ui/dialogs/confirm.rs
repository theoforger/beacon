// SPDX-License-Identifier: GPL-3.0-or-later

//! The alert that asks before something is done: Cancel, which Escape also
//! chooses, and the action's own button.

use adw::prelude::*;
use gettextrs::gettext;

const CANCEL: &str = "cancel";
const CONFIRM: &str = "confirm";

/// An alert with `heading` and `body` whose `label` button calls
/// `confirmed`. A suggested action is the default response; a destructive
/// one has none, as the HIG keeps Return off destructive buttons.
pub fn dialog(
    heading: &str,
    body: &str,
    label: &str,
    appearance: adw::ResponseAppearance,
    confirmed: impl Fn() + 'static,
) -> adw::AlertDialog {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_response(CANCEL, &gettext("_Cancel"));
    dialog.add_response(CONFIRM, label);
    dialog.set_response_appearance(CONFIRM, appearance);
    if appearance == adw::ResponseAppearance::Suggested {
        dialog.set_default_response(Some(CONFIRM));
    }
    dialog.set_close_response(CANCEL);
    dialog.connect_response(Some(CONFIRM), move |_, _| confirmed());
    dialog
}
