//! Provider account registry, login/logout lifecycle, and session health checks.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::Events;
use mono_core::{Capability, MusicProvider, ProviderCapabilities, ProviderId, UserProfile};
use rust_i18n::t;

use super::{Account, AppEvent, AppState, Load, Route};

impl AppState {
    // --------------------------------------------------------------- accounts

    /// Providers that have an implementation, in display order.
    pub fn available_providers(&self) -> Vec<ProviderId> {
        self.accounts.keys().copied().collect()
    }

    pub fn provider_caps(&self, id: ProviderId) -> ProviderCapabilities {
        self.accounts
            .get(&id)
            .map(|a| a.provider.capabilities())
            .unwrap_or_default()
    }

    pub fn account(&self, id: ProviderId) -> Option<&Account> {
        self.accounts.get(&id)
    }

    pub fn provider(&self, id: ProviderId) -> Option<Arc<dyn MusicProvider>> {
        self.accounts.get(&id).map(|a| a.provider.clone())
    }

    /// Logged-in online accounts, in display order (Local has its own sidebar group).
    pub fn signed_in(&self) -> Vec<(ProviderId, &Account)> {
        self.accounts
            .iter()
            .filter(|(_, a)| a.provider.capabilities().requires_login && a.user.is_some())
            .map(|(id, a)| (*id, a))
            .collect()
    }

    /// The platform that goes first where one has to: see [`lead_platform`].
    pub fn primary(&self) -> ProviderId {
        lead_platform(&self.accounts)
    }

    pub fn primary_user(&self) -> Option<&UserProfile> {
        self.account(self.primary()).and_then(|a| a.user.as_ref())
    }

    pub(super) fn restore_account(&mut self, id: ProviderId, cx: &mut Events) {
        let Some(account) = self.accounts.get_mut(&id) else {
            return;
        };
        account.restoring = true;
        let p = account.provider.clone();
        self.account_io(
            id,
            cx,
            async move { p.current_user().await },
            move |this, res, cx| {
                if let Some(a) = this.accounts.get_mut(&id) {
                    a.restoring = false;
                }
                match res {
                    Ok(Some(user)) => this.on_user(id, user, cx),
                    Ok(None) => {
                        if let Some(a) = this.accounts.get_mut(&id) {
                            a.user = None;
                            a.playlists.clear();
                            a.liked.clear();
                            a.saved_albums.clear();
                            a.followed_artists.clear();
                        }
                        let _ = this.db.clear_provider_cache(id);
                    }
                    Err(e) if mono_core::is_session_expired(&e) => {
                        log::info!("{} session expired on startup: {e}", id.name());
                        this.mark_session_expired(id, cx);
                    }
                    Err(e) => cx.emit(AppEvent::Error(
                        t!("state.login_check_failed", provider = id.name(), error = e)
                            .into_owned(),
                    )),
                }
            },
        );
    }

    /// Persist any provider session that was silently renewed in memory, and
    /// raise the re-login prompt for accounts whose provider flagged its
    /// session as rejected.
    pub(super) fn check_sessions(&mut self, cx: &mut Events) {
        self.flush_updated_sessions();
        let newly: Vec<ProviderId> = self
            .accounts
            .iter()
            .filter(|(_, a)| {
                !a.expired
                    && a.user.is_some()
                    && a.provider.session_health().is_some_and(|h| h.is_expired())
            })
            .map(|(id, _)| *id)
            .collect();
        for id in newly {
            log::info!("{} session rejected at runtime", id.name());
            self.mark_session_expired(id, cx);
        }
    }

    pub(super) fn flush_updated_sessions(&mut self) {
        for id in self.available_providers() {
            let a = &self.accounts[&id];
            if a.provider
                .session_health()
                .is_some_and(|h| h.take_updated())
            {
                self.persist_session(id);
            }
        }
    }

    /// Keep the account and its cached library visible (other platforms and
    /// cached pages keep working) and ask once to sign in again.
    fn mark_session_expired(&mut self, id: ProviderId, cx: &mut Events) {
        let Some(a) = self.accounts.get_mut(&id) else {
            return;
        };
        if a.expired {
            return;
        }
        a.expired = true;
        cx.emit(AppEvent::SessionExpired(id));
        cx.notify();
    }

    /// Renew every live session the platform can renew silently, and save
    /// the renewed cookies / keys.
    pub(super) fn keep_sessions_alive(&mut self, cx: &mut Events) {
        let live: Vec<(ProviderId, Arc<dyn MusicProvider>)> = self
            .accounts
            .iter()
            .filter(|(_, a)| a.user.is_some() && !a.expired && a.provider.is_logged_in())
            .map(|(id, a)| (*id, a.provider.clone()))
            .collect();
        for (id, p) in live {
            self.account_io(
                id,
                cx,
                async move { p.keep_alive().await },
                move |this, res, cx| match res {
                    Ok(()) => this.persist_session(id),
                    Err(e) if mono_core::is_session_expired(&e) => {
                        this.mark_session_expired(id, cx)
                    }
                    Err(e) => log::warn!("{} keep-alive failed: {e}", id.name()),
                },
            );
        }
    }

    pub fn verify_login(
        &mut self,
        id: ProviderId,
        client: Arc<dyn MusicProvider>,
        expected: Option<String>,
        cx: &mut Events,
    ) {
        let p = client.clone();
        self.account_io(
            id,
            cx,
            async move { p.current_user().await },
            move |this, res, cx| match res {
                Ok(Some(user)) => {
                    if expected.as_ref().is_some_and(|uid| {
                        *uid != user.id || !this.profiles(id).iter().any(|(u, _)| u.id == *uid)
                    }) {
                        cx.emit(AppEvent::Error(t!("state.login_no_account").into_owned()));
                        return;
                    }
                    this.persist_session(id);
                    if let Err(e) = this.save_profile(id, user.clone(), client.as_ref()) {
                        cx.emit(AppEvent::Error(e.to_string()));
                        return;
                    }
                    this.accounts.insert(id, Account::new(client));
                    this.reset_library(id, cx);
                    cx.emit(AppEvent::Notify(
                        t!(
                            "state.logged_in",
                            provider = id.name(),
                            user = user.nickname
                        )
                        .into_owned(),
                    ));
                    this.on_user(id, user, cx);
                }
                Ok(None) => cx.emit(AppEvent::Error(t!("state.login_no_account").into_owned())),
                Err(e) => cx.emit(AppEvent::Error(
                    t!("state.login_failed", error = e).into_owned(),
                )),
            },
        );
    }
    fn on_user(&mut self, id: ProviderId, user: UserProfile, cx: &mut Events) {
        let Some(account) = self.accounts.get_mut(&id) else {
            return;
        };
        let uid = user.id.clone();
        if id != ProviderId::LOCAL
            && let Err(e) = self.db.save_account_profile(id, &user)
        {
            log::warn!("save account profile failed for {}: {e}", id.key());
        }
        account.user = Some(user);
        let p = account.provider.clone();
        self.persist_session(id);
        self.pages.entries.retain(|r, _| {
            !matches!(
                r,
                Route::Daily(p)
                    | Route::Radio(p)
                    | Route::Playlist(p, _)
                    | Route::Album(p, _)
                    | Route::Artist(p, _)
                    if *p == id
            )
        });
        if matches!(self.charts.lists.get(&id), Some(Load::Failed(_))) {
            self.charts.lists.remove(&id);
        }
        self.charts
            .details
            .retain(|(p, _), v| *p != id || !matches!(v, Load::Failed(_)));
        if self.home_platforms().contains(&id) {
            self.load_home_of(id, cx);
        }
        if id == self.chart_provider {
            self.load_charts(id, true, cx);
        }

        let p2 = p.clone();
        let user_id = uid.clone();
        self.account_io(
            id,
            cx,
            async move { p2.user_playlists(&user_id).await },
            move |this, res, cx| match res {
                Ok(list) => {
                    if id != ProviderId::LOCAL
                        && let Err(e) = this.db.save_collection(id, "playlists", &list)
                    {
                        log::warn!("save playlists collection failed for {}: {e}", id.key());
                    }
                    if let Some(a) = this.accounts.get_mut(&id) {
                        a.playlists = list;
                    }
                }
                Err(e) if !mono_core::is_unsupported(&e) => cx.emit(AppEvent::Error(
                    t!("state.playlist_load_failed", error = e).into_owned(),
                )),
                Err(_) => {}
            },
        );
        let p2 = p.clone();
        self.account_io(
            id,
            cx,
            async move { p2.liked_track_ids(&uid).await },
            move |this, res, _| {
                if let (Ok(ids), Some(a)) = (res, this.accounts.get_mut(&id)) {
                    if id != ProviderId::LOCAL
                        && let Err(e) = this.db.save_collection(id, "liked", &ids)
                    {
                        log::warn!("save liked collection failed for {}: {e}", id.key());
                    }
                    a.liked = ids.into_iter().collect();
                }
            },
        );
        self.reload_collections(id, p, cx);
        cx.notify();
    }

    pub(super) fn logout(&mut self, id: ProviderId, cx: &mut Events) {
        let Some(account) = self.accounts.get_mut(&id) else {
            return;
        };
        account.provider.logout();
        if let Some(client) = Self::new_client(id) {
            *account = Account::new(client);
        }
        self.reset_library(id, cx);
        // With nobody signed in any more the default platform takes over.
        self.ensure_home(cx);
        cx.emit(AppEvent::Notify(
            t!("state.logged_out", provider = id.name()).into_owned(),
        ));
        cx.notify();
    }

    /// Forget what belongs to an account, also what is cached of it.
    pub(super) fn reset_library(&mut self, id: ProviderId, cx: &mut Events) {
        self.clear_library_cache(id);
        self.close_library(id, cx);
    }

    pub(super) fn clear_library_cache(&self, id: ProviderId) {
        if let Err(e) = self.db.clear_provider_cache(id) {
            log::warn!("clear provider cache failed for {}: {e}", id.key());
        }
    }

    /// Take an account's library off the screen; what is cached stays.
    pub(super) fn close_library(&mut self, id: ProviderId, cx: &mut Events) {
        self.home.remove(&id);
        self.home_stream.reset();
        self.pages.entries.clear();
        // Leave pages that belong to the signed-out account.
        let stale = |r: &Route| {
            matches!(
                r,
                Route::Daily(p) | Route::Radio(p) | Route::Playlist(p, _) if *p == id
            )
        };
        self.search.reset();
        if self.library_source == Some(id) {
            self.library_source = None;
        }
        self.pages.back_stack.retain(|r| !stale(r));
        if stale(&self.route) {
            self.route = Route::Home;
            cx.emit(AppEvent::Navigated);
        }
    }

    pub(super) fn persist_session(&mut self, id: ProviderId) {
        if id == ProviderId::LOCAL {
            return;
        }
        if let Some(user) = self.account(id).and_then(|a| a.user.clone())
            && let Some(p) = self.provider(id)
            && let Err(e) = self.save_profile(id, user, p.as_ref())
        {
            log::error!("{}: {e}", id.key());
        }
    }

    pub(super) fn account_io<
        T: Send + 'static,
        F: std::future::Future<Output = anyhow::Result<T>> + Send + 'static,
    >(
        &self,
        id: ProviderId,
        cx: &mut Events,
        fut: F,
        done: impl FnOnce(&mut Self, anyhow::Result<T>, &mut Events) + 'static,
    ) {
        let Some(client) = self.provider(id) else {
            return;
        };
        self.io(cx, fut, move |this, result, cx| {
            if this.provider(id).is_some_and(|p| Arc::ptr_eq(&client, &p)) {
                done(this, result, cx);
            }
        });
    }
}

/// The first signed-in platform with a home page, else the default platform:
/// it leads lists of platforms and answers the search box's suggestions.
pub(super) fn lead_platform(accounts: &BTreeMap<ProviderId, Account>) -> ProviderId {
    accounts
        .iter()
        .find(|(_, a)| {
            let caps = a.provider.capabilities();
            caps.requires_login && a.user.is_some() && caps.has(Capability::Home)
        })
        .map_or_else(crate::online::default_platform, |(id, _)| *id)
}
