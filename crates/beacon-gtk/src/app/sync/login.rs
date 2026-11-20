// SPDX-License-Identifier: GPL-3.0-or-later

//! Logging in and out from the Sync page: Login Flow v2 through the
//! browser, or a password turned into an app password; the app password
//! goes to the keyring and the account to the library.

use std::sync::Arc;

use adw::prelude::*;
use beacon_core::SyncError;
use beacon_core::services::http_client;
use beacon_core::store::SyncAccount;
use beacon_core::sync::keyring;
use beacon_core::sync::nextcloud::{
    self, BrowserLogin, Credentials, LoginAttempt, NextcloudBackend,
};
use gettextrs::gettext;
use gtk::gio;
use url::Url;

use super::{LoggingIn, POLL_EVERY, SyncCommand, SyncMsg, command};
use crate::app::library::Parts;
use crate::app::{App, AppMsg};
use crate::ui::dialogs::confirm;
use crate::ui::dialogs::sync_page::SyncPageOutput;

impl App {
    pub(super) fn sync_page_output(&mut self, output: SyncPageOutput) {
        match output {
            SyncPageOutput::LogInWithBrowser { server } => {
                let Some(server) = self.parse_server(&server) else {
                    return;
                };
                let attempt = self.start_login(true);
                self.sender.spawn(async move {
                    let result = nextcloud::start_browser_login(&http_client(), &server).await;
                    command(SyncCommand::BrowserLogin(attempt, result))
                });
            }
            SyncPageOutput::LogInWithPassword {
                server,
                user,
                password,
            } => {
                let Some(server) = self.parse_server(&server) else {
                    return;
                };
                let attempt = self.start_login(false);
                let user = user.trim().to_owned();
                self.finish_login(attempt, async move {
                    let credentials =
                        nextcloud::log_in_with_password(&http_client(), &server, &user, &password)
                            .await?;
                    // The server made an app password, unless the password
                    // already was one, which must not be revoked.
                    let made = credentials.app_password != password;
                    Ok((credentials, made))
                });
            }
            SyncPageOutput::CancelLogIn => {
                // Too late once the credentials are being kept: the login
                // finishes instead.
                self.sync.cancel_login();
                self.show_sync();
            }
            SyncPageOutput::LogOut => self.ask_log_out(),
            SyncPageOutput::SetActive(active) => {
                let Some(account) = &mut self.sync.account else {
                    return;
                };
                account.active = active;
                self.show_sync();
                self.job(Parts::NONE, false, move |store| {
                    store.set_sync_active(active)
                });
                if active {
                    self.request_sync(true);
                }
            }
            SyncPageOutput::SyncNow => self.request_sync(true),
            SyncPageOutput::SyncEverything => self.confirm_sync_everything(),
        }
    }

    fn parse_server(&self, server: &str) -> Option<Url> {
        match nextcloud::server_url(server) {
            Ok(url) => Some(url),
            Err(err) => {
                self.sync_failed(&err, true);
                None
            }
        }
    }

    fn start_login(&mut self, browser: bool) -> Arc<LoginAttempt> {
        let attempt = Arc::new(LoginAttempt::default());
        self.sync.logging_in = Some(LoggingIn {
            browser,
            attempt: attempt.clone(),
        });
        self.show_sync();
        attempt
    }

    /// Open the login page in the browser (the OpenURI portal), then wait
    /// for the user to approve it there.
    pub(super) fn browser_login(
        &mut self,
        attempt: &Arc<LoginAttempt>,
        result: Result<BrowserLogin, SyncError>,
    ) {
        // Cancelled meanwhile: nothing was approved, so nothing to revoke.
        if !self.sync.is_current(attempt) {
            return;
        }
        let login = match result {
            Ok(login) => login,
            Err(err) => {
                self.logged_in(attempt, Err(err));
                return;
            }
        };
        let window = self.window();
        let sender = self.sender.clone();
        let failed = attempt.clone();
        gtk::UriLauncher::new(login.login.as_str()).launch(
            window.as_ref(),
            gio::Cancellable::NONE,
            move |result| {
                if let Err(err) = result {
                    tracing::warn!("could not open the login page: {err}");
                    sender.input(AppMsg::Sync(SyncMsg::LoginPageFailed(failed)));
                }
            },
        );
        let polled = attempt.clone();
        self.finish_login(attempt.clone(), async move {
            let credentials =
                nextcloud::wait_for_browser_login(&http_client(), &login, POLL_EVERY, &polled)
                    .await?;
            Ok((credentials, true))
        });
    }

    /// Once `login` has the app password (and whether the server made it
    /// for Beacon): keep it in the keyring and the account in the library,
    /// unless the attempt was cancelled first; then an app password made
    /// for it is revoked instead.
    fn finish_login(
        &self,
        attempt: Arc<LoginAttempt>,
        login: impl Future<Output = Result<(Credentials, bool), SyncError>> + Send + 'static,
    ) {
        let Some(library) = self.library.clone() else {
            return;
        };
        let label = gettext("Beacon Sync Account");
        self.sender.spawn(async move {
            let result = async {
                let (credentials, made) = login.await?;
                if !attempt.keep() {
                    if made && let Err(err) = nextcloud::revoke(&http_client(), &credentials).await
                    {
                        tracing::warn!("could not revoke a cancelled login: {err}");
                    }
                    return Err(SyncError::Cancelled);
                }
                keyring::save(&credentials, &label).await?;
                let account = library.with_store(|store| {
                    store.set_sync_account(&credentials.server, &credentials.user)?;
                    store.sync_account()
                })?;
                let account = account.ok_or(SyncError::NotConfigured)?;
                Ok((account, credentials))
            }
            .await;
            command(SyncCommand::LoggedIn(attempt, result))
        });
    }

    pub(super) fn logged_in(
        &mut self,
        attempt: &Arc<LoginAttempt>,
        result: Result<(SyncAccount, Credentials), SyncError>,
    ) {
        // Cancelled meanwhile, so nothing was kept: forget it. A newer
        // login may be under way.
        if !self.sync.is_current(attempt) {
            return;
        }
        self.sync.logging_in = None;
        match result {
            Ok((account, credentials)) => {
                self.sync_toast(&gettext("Logged in as {user}").replace("{user}", &account.user));
                self.sync.account = Some(account);
                self.sync.backend = Some(NextcloudBackend::new(http_client(), credentials));
                self.show_sync();
                // The first sync merges both sides.
                self.request_sync(true);
            }
            Err(err) => {
                self.show_sync();
                self.sync_failed(&err, true);
            }
        }
    }

    /// Log Out was pressed: it goes ahead at once unless changes wait to be
    /// sent, which it would drop; then it asks first.
    fn ask_log_out(&self) {
        let Some(library) = self.library.clone() else {
            return;
        };
        self.sender.spawn_blocking(move || {
            // Unknown counts as waiting: better to ask once too often.
            let pending = library
                .with_store(|store| store.has_pending_changes())
                .unwrap_or(true);
            command(SyncCommand::LogOutAsked(pending))
        });
    }

    /// Ask before dropping changes not yet synced, as Unsubscribe asks:
    /// Cancel or Escape keeps the account.
    pub(super) fn confirm_log_out(&self) {
        let input = self.sender.clone();
        let dialog = confirm::dialog(
            &gettext("Log Out?"),
            &gettext("Changes made since the last sync will not reach the server"),
            &gettext("_Log Out"),
            adw::ResponseAppearance::Destructive,
            move || input.input(AppMsg::Sync(SyncMsg::ConfirmLogOut)),
        );
        // Over Preferences, where Log Out was pressed.
        let page = self.sync.page.upgrade().filter(|page| page.is_mapped());
        dialog.present(page.as_ref());
    }

    /// Sync Everything Again sends the whole library and fetches all the
    /// server has, as the first sync did; ask first, over Preferences.
    fn confirm_sync_everything(&self) {
        let input = self.sender.clone();
        let dialog = confirm::dialog(
            &gettext("Sync Everything Again?"),
            &gettext(
                "Beacon sends its whole library to the server and fetches everything the \
                 server has, as the first sync did. Nothing is removed on either side",
            ),
            &gettext("_Sync"),
            adw::ResponseAppearance::Suggested,
            move || input.input(AppMsg::Sync(SyncMsg::ConfirmSyncEverything)),
        );
        let page = self.sync.page.upgrade().filter(|page| page.is_mapped());
        dialog.present(page.as_ref());
    }

    /// Log Out: forget the account first, so a sync still running stops
    /// and changes nothing more; then revoke the app password and forget
    /// the keyring item even if that fails, as Nextcloud's docs advise.
    /// Erase All Data: sign out as Log Out does, but leave the library,
    /// which is about to go. The work returned revokes the app password on
    /// the server and forgets the keyring's copy.
    pub(in crate::app) fn sign_out_for_erase(
        &mut self,
    ) -> impl std::future::Future<Output = ()> + Send + 'static {
        let backend = self.sync.backend.take();
        self.sync.account = None;
        self.sync.on_close.set(false);
        if let Some((source, _)) = self.sync.timer.take() {
            source.remove();
        }
        async move {
            if let Some(backend) = backend
                && let Err(err) = nextcloud::revoke(&http_client(), backend.credentials()).await
            {
                tracing::warn!("could not revoke the app password: {err}");
            }
            if let Err(err) = keyring::forget().await {
                tracing::warn!("could not forget the app password: {err}");
            }
        }
    }

    pub(super) fn log_out(&mut self) {
        let backend = self.sync.backend.take();
        self.sync.account = None;
        if let Some((source, _)) = self.sync.timer.take() {
            source.remove();
        }
        self.show_sync();
        let Some(library) = self.library.clone() else {
            return;
        };
        self.sender.spawn(async move {
            let removed = library.with_store(|store| store.remove_sync_account());
            if let Some(backend) = backend
                && let Err(err) = nextcloud::revoke(&http_client(), backend.credentials()).await
            {
                tracing::warn!("could not revoke the app password: {err}");
            }
            let forgotten = keyring::forget().await;
            command(SyncCommand::LoggedOut(
                removed.map_err(SyncError::from).and(forgotten),
            ))
        });
    }
}
