// SPDX-License-Identifier: GPL-3.0-or-later

mod app;
mod config;
mod navigation;
mod player;
mod ui;

use gettextrs::{LocaleCategory, gettext};

use adw::prelude::*;
use gtk::{gio, glib};
use tracing_subscriber::EnvFilter;

use crate::app::Window;
use crate::config::{APP_ID, GETTEXT_PACKAGE, LOCALEDIR};

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    setup_gettext();

    gio::resources_register_include!("beacon.gresource")
        .expect("the bundled GResource is always valid");

    glib::set_application_name(&gettext("Beacon"));

    let app = adw::Application::builder().application_id(APP_ID).build();
    setup_app_actions(&app);

    // One window: activating again brings it forward.
    app.connect_activate(|app| match app.active_window() {
        Some(window) => window.present(),
        None => Window::new(app).present(),
    });
    app.run();
    if app::relaunch_wanted() {
        relaunch();
    }
}

/// Erase All Data closed Beacon to start again empty: become a new Beacon,
/// which erases everything before it opens the library. The old one's bus
/// name goes with its connection, closed as this process is replaced.
fn relaunch() {
    use std::os::unix::process::CommandExt;

    let err = std::process::Command::new("/proc/self/exe")
        .args(std::env::args_os().skip(1))
        .exec();
    tracing::error!("could not start Beacon again: {err}");
}

fn setup_gettext() {
    // SAFETY: called once at startup, before any other thread exists.
    #[expect(unsafe_code, reason = "setlocale is unsafe only beside other threads")]
    unsafe {
        gettextrs::setlocale(LocaleCategory::LcAll, "");
    }
    if let Err(err) = gettextrs::bindtextdomain(GETTEXT_PACKAGE, LOCALEDIR) {
        tracing::warn!("could not bind the text domain: {err}");
    }
    if let Err(err) = gettextrs::bind_textdomain_codeset(GETTEXT_PACKAGE, "UTF-8") {
        tracing::warn!("could not set the text domain codeset: {err}");
    }
    if let Err(err) = gettextrs::textdomain(GETTEXT_PACKAGE) {
        tracing::warn!("could not switch to the text domain: {err}");
    }
}

/// Every action with a shortcut, and its keys. Each is listed in
/// `data/shortcuts-dialog.ui` (checked by a test). Ctrl+Space plays and
/// pauses, as in GNOME Podcasts. Ctrl+Left, Ctrl+Right and Shift+Ctrl+Right
/// (skips and Next Episode) are the window's own (`app::setup`), so text
/// fields keep them.
const ACCELS: &[(&str, &[&str])] = &[
    ("app.quit", &["<Control>q"]),
    ("window.close", &["<Control>w"]),
    ("win.search", &["<Control>f"]),
    ("win.back", &["<Alt>Left", "Back"]),
    ("win.refresh", &["<Control>r", "F5"]),
    ("win.details", &["F9"]),
    ("win.preferences", &["<Control>comma"]),
    ("win.play-pause", &["<Control>space"]),
];

fn setup_app_actions(app: &adw::Application) {
    let quit = gio::ActionEntry::builder("quit")
        // Closing each window, rather than quitting outright, saves the
        // window's state and lets it sync once more.
        .activate(|app: &adw::Application, _, _| {
            for window in app.windows() {
                window.close();
            }
        })
        .build();
    app.add_action_entries([quit]);

    for (action, accels) in ACCELS {
        app.set_accels_for_action(action, accels);
    }
}

#[cfg(test)]
mod tests {
    use super::ACCELS;
    use crate::app::PLAYBACK_KEYS;

    const DIALOG: &str = include_str!("../../../data/shortcuts-dialog.ui");

    #[test]
    fn every_shortcut_is_in_the_shortcuts_dialog() {
        for (action, _) in ACCELS {
            let property = format!("<property name=\"action-name\">{action}</property>");
            assert!(DIALOG.contains(&property), "{action} is missing");
        }
        for accel in PLAYBACK_KEYS {
            let escaped = accel.replace('<', "&lt;").replace('>', "&gt;");
            let property = format!("<property name=\"accelerator\">{escaped}</property>");
            assert!(DIALOG.contains(&property), "{accel} is missing");
        }
    }

    #[test]
    fn no_key_is_taken_twice() {
        let mut seen = Vec::new();
        let playback: &[&str] = &PLAYBACK_KEYS;
        for accels in ACCELS.iter().map(|(_, accels)| *accels).chain([playback]) {
            for accel in accels {
                let key = accel.to_lowercase();
                assert!(!seen.contains(&key), "{accel} is taken twice");
                seen.push(key);
            }
        }
    }
}
