//! Login dialog: account + password and phone + SMS code forms, QR codes
//! (NetEase text QR, QQ / WeChat PNGs) and browser login (ephemeral WebView2
//! window with automatic cookie capture, plus a collapsible manual Cookie /
//! cURL / JSON paste fallback).

use std::sync::Arc;
use std::time::Duration;

use super::widgets::{lucide, sz};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Sizable as _, StyledExt as _, WindowExt as _};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{
    Credentials, LoginChallenge, LoginMethod, LoginStatus, ProviderId, QrImage, QrVariant,
};
use qrcode::{Color, QrCode};
use rust_i18n::t;

use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpListener;
use url::Url;

use super::MonoApp;
use crate::runtime;
use crate::state::AppState;
use crate::webview_login;

enum QrVisual {
    Matrix { modules: Vec<bool>, width: usize },
    Image(Arc<Image>),
}

/// The form of [`LoginMethod::Password`] / [`LoginMethod::SmsCode`].
struct CredForm {
    /// Calling code, `86` by default.
    country: Entity<InputState>,
    /// Phone number (or email, for a password).
    account: Entity<InputState>,
    /// Password or SMS code.
    secret: Entity<InputState>,
    /// Seconds before another SMS code may be requested.
    resend_in: u32,
    sending: bool,
    submitting: bool,
    notice: Option<String>,
    error: Option<String>,
    _subs: Vec<Subscription>,
}

enum Phase {
    Loading,
    Form(CredForm),
    ShowQr {
        visual: QrVisual,
        scanned: Option<String>,
    },
    ShowCookie {
        challenge: LoginChallenge,
        open_url: String,
        instructions: String,
        input: Entity<InputState>,
        show_manual: bool,
        webview_open: bool,
        submitting: bool,
        error: Option<String>,
    },
    ShowOAuth {
        challenge: LoginChallenge,
        authorize_url: String,
        input: Entity<InputState>,
        show_manual: bool,
        listening: bool,
        submitting: bool,
        error: Option<String>,
    },
    Expired,
    Failed(String),
}

pub struct LoginView {
    state: Entity<AppState>,
    provider_id: ProviderId,
    methods: &'static [LoginMethod],
    method: LoginMethod,
    phase: Phase,
    _poll: Option<Task<()>>,
    /// SMS send + resend countdown, apart from `_poll` so submitting keeps it.
    _countdown: Option<Task<()>>,
}

impl LoginView {
    fn new(
        state: Entity<AppState>,
        provider_id: ProviderId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let methods = state.read(cx).provider_caps(provider_id).login_methods;
        let method = methods
            .first()
            .copied()
            .unwrap_or(LoginMethod::Qr(QrVariant::App));
        let mut this = Self {
            state,
            provider_id,
            methods,
            method,
            phase: Phase::Loading,
            _poll: None,
            _countdown: None,
        };
        this.start(window, cx);
        this
    }

    fn switch_method(&mut self, method: LoginMethod, window: &mut Window, cx: &mut Context<Self>) {
        if self.method == method {
            return;
        }
        self.method = method;
        self.start(window, cx);
        cx.notify();
    }

    fn launch_webview_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(spec) = webview_login::web_login(self.provider_id) else {
            if let Phase::ShowCookie { open_url, .. } = &self.phase
                && !open_url.is_empty()
            {
                let url = open_url.clone();
                open_in_web_browser(&url, cx);
            }
            return;
        };
        let (challenge, open_url) = match &mut self.phase {
            Phase::ShowCookie {
                challenge,
                open_url,
                webview_open,
                submitting,
                error,
                ..
            } => {
                if *webview_open || *submitting {
                    return;
                }
                *webview_open = true;
                *error = None;
                (challenge.clone(), open_url.clone())
            }
            _ => return,
        };
        cx.notify();

        let Some(provider) = self.state.read(cx).provider(self.provider_id) else {
            return;
        };
        let provider_id = self.provider_id;
        let title = t!("login.title", provider = provider_id.name()).into_owned();

        self._poll = Some(cx.spawn_in(window, async move |this, cx| {
            let captured = runtime::handle()
                .spawn(async move {
                    webview_login::login_for_cookies(
                        title,
                        open_url,
                        spec.target_host.into(),
                        spec.cookie_uri.into(),
                        spec.required,
                    )
                    .await
                })
                .await;

            let cookie = match captured {
                Ok(Ok(cookie)) => cookie,
                Ok(Err(e)) => {
                    let _ = this.update(cx, |v, cx| {
                        if let Phase::ShowCookie {
                            webview_open,
                            error,
                            ..
                        } = &mut v.phase
                        {
                            *webview_open = false;
                            *error = Some(e.to_string());
                        }
                        cx.notify();
                    });
                    return;
                }
                Err(e) => {
                    let _ = this.update(cx, |v, cx| {
                        if let Phase::ShowCookie {
                            webview_open,
                            error,
                            ..
                        } = &mut v.phase
                        {
                            *webview_open = false;
                            *error = Some(e.to_string());
                        }
                        cx.notify();
                    });
                    return;
                }
            };

            let _ = this.update(cx, |v, cx| {
                if let Phase::ShowCookie {
                    webview_open,
                    submitting,
                    ..
                } = &mut v.phase
                {
                    *webview_open = false;
                    *submitting = true;
                }
                cx.notify();
            });

            let p = provider.clone();
            let res = runtime::handle()
                .spawn(async move { p.login_complete(&challenge, &cookie).await })
                .await;

            let _ = this.update_in(cx, |v, window, cx| match res {
                Ok(Ok(())) => {
                    v.state
                        .update(cx, |s, cx| s.on_login_confirmed(provider_id, cx));
                    window.close_dialog(cx);
                }
                Ok(Err(e)) => {
                    if let Phase::ShowCookie {
                        submitting, error, ..
                    } = &mut v.phase
                    {
                        *submitting = false;
                        *error = Some(e.to_string());
                    }
                    cx.notify();
                }
                Err(e) => {
                    if let Phase::ShowCookie {
                        submitting, error, ..
                    } = &mut v.phase
                    {
                        *submitting = false;
                        *error = Some(e.to_string());
                    }
                    cx.notify();
                }
            });
        }));
    }

    fn toggle_manual_cookie(&mut self, cx: &mut Context<Self>) {
        match &mut self.phase {
            Phase::ShowCookie { show_manual, .. } | Phase::ShowOAuth { show_manual, .. } => {
                *show_manual = !*show_manual;
                cx.notify();
            }
            _ => {}
        }
    }

    fn open_oauth_browser(&mut self, cx: &mut Context<Self>) {
        if let Phase::ShowOAuth { authorize_url, .. } = &self.phase {
            let url = authorize_url.clone();
            open_in_web_browser(&url, cx);
        }
    }

    fn submit_oauth(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (challenge, raw) = match &mut self.phase {
            Phase::ShowOAuth {
                challenge,
                input,
                submitting,
                error,
                ..
            } => {
                if *submitting {
                    return;
                }
                let raw = input.read(cx).value().to_string();
                if raw.trim().is_empty() {
                    *error = Some(t!("login.oauth_code_first").into_owned());
                    cx.notify();
                    return;
                }
                *submitting = true;
                *error = None;
                (challenge.clone(), raw)
            }
            _ => return,
        };
        cx.notify();

        let Some(provider) = self.state.read(cx).provider(self.provider_id) else {
            return;
        };
        let provider_id = self.provider_id;
        self._poll = Some(cx.spawn_in(window, async move |this, cx| {
            let p = provider.clone();
            let res = runtime::handle()
                .spawn(async move { p.login_complete(&challenge, &raw).await })
                .await;
            let _ = this.update_in(cx, |v, window, cx| match res {
                Ok(Ok(())) => {
                    v.state
                        .update(cx, |s, cx| s.on_login_confirmed(provider_id, cx));
                    window.close_dialog(cx);
                }
                Ok(Err(e)) => {
                    if let Phase::ShowOAuth {
                        submitting, error, ..
                    } = &mut v.phase
                    {
                        *submitting = false;
                        *error = Some(e.to_string());
                    }
                    cx.notify();
                }
                Err(e) => {
                    if let Phase::ShowOAuth {
                        submitting, error, ..
                    } = &mut v.phase
                    {
                        *submitting = false;
                        *error = Some(e.to_string());
                    }
                    cx.notify();
                }
            });
        }));
    }

    fn submit_cookie(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (challenge, raw) = match &mut self.phase {
            Phase::ShowCookie {
                challenge,
                input,
                submitting,
                webview_open,
                error,
                ..
            } => {
                if *submitting || *webview_open {
                    return;
                }
                let raw = input.read(cx).value().to_string();
                if raw.trim().is_empty() {
                    *error = Some(t!("login.cookie_first").into_owned());
                    cx.notify();
                    return;
                }
                *submitting = true;
                *error = None;
                (challenge.clone(), raw)
            }
            _ => return,
        };
        cx.notify();

        let Some(provider) = self.state.read(cx).provider(self.provider_id) else {
            return;
        };
        let provider_id = self.provider_id;
        self._poll = Some(cx.spawn_in(window, async move |this, cx| {
            let p = provider.clone();
            let res = runtime::handle()
                .spawn(async move { p.login_complete(&challenge, &raw).await })
                .await;
            let _ = this.update_in(cx, |v, window, cx| match res {
                Ok(Ok(())) => {
                    v.state
                        .update(cx, |s, cx| s.on_login_confirmed(provider_id, cx));
                    window.close_dialog(cx);
                }
                Ok(Err(e)) => {
                    if let Phase::ShowCookie {
                        submitting, error, ..
                    } = &mut v.phase
                    {
                        *submitting = false;
                        *error = Some(e.to_string());
                    }
                    cx.notify();
                }
                Err(e) => {
                    if let Phase::ShowCookie {
                        submitting, error, ..
                    } = &mut v.phase
                    {
                        *submitting = false;
                        *error = Some(e.to_string());
                    }
                    cx.notify();
                }
            });
        }));
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prev = std::mem::replace(&mut self.phase, Phase::Loading);
        self._countdown = None;
        if matches!(self.method, LoginMethod::Password | LoginMethod::SmsCode) {
            self._poll = None;
            self.phase = Phase::Form(self.new_form(prev, window, cx));
            return;
        }
        let Some(provider) = self.state.read(cx).provider(self.provider_id) else {
            self.phase = Phase::Failed(
                t!("login.unsupported", provider = self.provider_id.name()).into_owned(),
            );
            return;
        };
        let provider_id = self.provider_id;
        let method = self.method;
        self._poll = Some(cx.spawn_in(window, async move |this, cx| {
            let p = provider.clone();
            let created = runtime::handle()
                .spawn(async move { p.login_start(method).await })
                .await;
            let challenge = match created {
                Ok(Ok(c @ LoginChallenge::Qr { .. })) => c,
                Ok(Ok(
                    ref c @ LoginChallenge::Cookie {
                        ref open_url,
                        ref instructions,
                        ref placeholder,
                    },
                )) => {
                    let c = c.clone();
                    let open_url = open_url.clone();
                    let instructions = instructions.clone();
                    let placeholder = placeholder.clone();
                    let _ = this.update_in(cx, |v, window, cx| {
                        let input = cx
                            .new(|cx| InputState::new(window, cx).placeholder(placeholder.clone()));
                        v.phase = Phase::ShowCookie {
                            challenge: c,
                            open_url,
                            instructions,
                            input,
                            show_manual: webview_login::web_login(provider_id).is_none(),
                            webview_open: false,
                            submitting: false,
                            error: None,
                        };
                        cx.notify();
                    });
                    return;
                }
                Ok(Ok(
                    ref c @ LoginChallenge::OAuth {
                        ref authorize_url,
                        ref redirect_uri,
                        ref state,
                        ..
                    },
                )) => {
                    let c = c.clone();
                    let authorize_url = authorize_url.clone();
                    let redirect_uri = redirect_uri.clone();
                    let expected_state = state.clone();
                    let _ = this.update_in(cx, |v, window, cx| {
                        let input = cx.new(|cx| {
                            InputState::new(window, cx)
                                .placeholder(t!("login.oauth_placeholder").into_owned())
                        });
                        v.phase = Phase::ShowOAuth {
                            challenge: c.clone(),
                            authorize_url,
                            input,
                            show_manual: false,
                            listening: true,
                            submitting: false,
                            error: None,
                        };
                        cx.notify();
                    });

                    let html_ok = oauth_callback_html(&t!("login.oauth_callback_ok"));
                    let html_err = oauth_callback_html(&t!("login.oauth_callback_err"));
                    let callback = runtime::handle()
                        .spawn(async move {
                            wait_oauth_callback(&redirect_uri, &expected_state, &html_ok, &html_err)
                                .await
                        })
                        .await;
                    let code = match callback {
                        Ok(Ok(code)) => code,
                        Ok(Err(e)) => {
                            let _ = this.update(cx, |v, cx| {
                                if let Phase::ShowOAuth {
                                    listening,
                                    show_manual,
                                    error,
                                    ..
                                } = &mut v.phase
                                {
                                    *listening = false;
                                    *show_manual = true;
                                    *error = Some(
                                        t!("login.oauth_listener_failed", error = e).into_owned(),
                                    );
                                }
                                cx.notify();
                            });
                            return;
                        }
                        Err(_) => return,
                    };

                    let _ = this.update(cx, |v, cx| {
                        if let Phase::ShowOAuth {
                            listening,
                            submitting,
                            error,
                            ..
                        } = &mut v.phase
                        {
                            *listening = false;
                            *submitting = true;
                            *error = None;
                        }
                        cx.notify();
                    });

                    let p = provider.clone();
                    let res = runtime::handle()
                        .spawn(async move { p.login_complete(&c, &code).await })
                        .await;
                    let _ = this.update_in(cx, |v, window, cx| match res {
                        Ok(Ok(())) => {
                            v.state
                                .update(cx, |s, cx| s.on_login_confirmed(provider_id, cx));
                            window.close_dialog(cx);
                        }
                        Ok(Err(e)) => {
                            if let Phase::ShowOAuth {
                                submitting, error, ..
                            } = &mut v.phase
                            {
                                *submitting = false;
                                *error = Some(e.to_string());
                            }
                            cx.notify();
                        }
                        Err(e) => {
                            if let Phase::ShowOAuth {
                                submitting, error, ..
                            } = &mut v.phase
                            {
                                *submitting = false;
                                *error = Some(e.to_string());
                            }
                            cx.notify();
                        }
                    });
                    return;
                }
                Ok(Err(e)) => {
                    let _ = this.update(cx, |v, cx| {
                        v.phase = Phase::Failed(e.to_string());
                        cx.notify();
                    });
                    return;
                }
                Err(e) => {
                    let _ = this.update(cx, |v, cx| {
                        v.phase = Phase::Failed(e.to_string());
                        cx.notify();
                    });
                    return;
                }
            };
            log::info!("qr login key created ({provider_id:?}, {method:?})");
            let LoginChallenge::Qr { image, .. } = &challenge else {
                return;
            };
            let visual = match image.clone() {
                QrImage::Text(url) => {
                    let Ok(code) = QrCode::new(url.as_bytes()) else {
                        return;
                    };
                    let width = code.width();
                    let modules = code
                        .to_colors()
                        .into_iter()
                        .map(|c| c == Color::Dark)
                        .collect();
                    QrVisual::Matrix { modules, width }
                }
                QrImage::Image(bytes) => {
                    // WeChat serves JPEG, QQ serves PNG.
                    let format = if bytes.starts_with(&[0xFF, 0xD8]) {
                        ImageFormat::Jpeg
                    } else {
                        ImageFormat::Png
                    };
                    QrVisual::Image(Arc::new(Image::from_bytes(format, bytes)))
                }
            };
            let _ = this.update(cx, |v, cx| {
                v.phase = Phase::ShowQr {
                    visual,
                    scanned: None,
                };
                cx.notify();
            });

            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                log::debug!("qr login poll");
                let p = provider.clone();
                let c = challenge.clone();
                let status = runtime::handle()
                    .spawn(async move { p.login_poll(&c).await })
                    .await;
                let status = match status {
                    Ok(Ok(s)) => s,
                    _ => continue,
                };
                let done = this.update_in(cx, |v, window, cx| {
                    match status {
                        LoginStatus::Waiting => {}
                        LoginStatus::Scanned { nickname } => {
                            if let Phase::ShowQr { scanned, .. } = &mut v.phase {
                                *scanned = Some(
                                    nickname.unwrap_or_else(|| t!("login.scanned").into_owned()),
                                );
                            }
                        }
                        LoginStatus::Confirmed => {
                            v.state
                                .update(cx, |s, cx| s.on_login_confirmed(provider_id, cx));
                            window.close_dialog(cx);
                            return true;
                        }
                        LoginStatus::Expired => {
                            v.phase = Phase::Expired;
                            cx.notify();
                            return true;
                        }
                        LoginStatus::Failed(e) => {
                            v.phase = Phase::Failed(e);
                            cx.notify();
                            return true;
                        }
                    }
                    cx.notify();
                    false
                });
                if !matches!(done, Ok(false)) {
                    break;
                }
            }
        }));
    }
}

/// `+86` / ` 86 ` -> `86`; empty means mainland China.
fn calling_code(raw: &str) -> String {
    let code: String = raw.chars().filter(char::is_ascii_digit).collect();
    if code.is_empty() { "86".into() } else { code }
}

impl LoginView {
    fn new_form(&self, prev: Phase, window: &mut Window, cx: &mut Context<Self>) -> CredForm {
        // Keep what was typed when switching between password and SMS.
        let (country, account) = match &prev {
            Phase::Form(f) => (
                f.country.read(cx).value().to_string(),
                f.account.read(cx).value().to_string(),
            ),
            _ => ("86".to_string(), String::new()),
        };
        let password = self.method == LoginMethod::Password;
        let account_hint = if password {
            t!("login.account_placeholder")
        } else {
            t!("login.phone_placeholder")
        };
        let secret_hint = if password {
            t!("login.password_placeholder")
        } else {
            t!("login.code_placeholder")
        };
        let country = cx.new(|cx| InputState::new(window, cx).default_value(country));
        let account = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(account_hint)
                .default_value(account)
        });
        let secret = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(secret_hint)
                .masked(password)
        });
        let subs = vec![cx.subscribe_in(
            &secret,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit_form(window, cx);
                }
            },
        )];
        CredForm {
            country,
            account,
            secret,
            resend_in: 0,
            sending: false,
            submitting: false,
            notice: None,
            error: None,
            _subs: subs,
        }
    }

    fn send_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.state.read(cx).provider(self.provider_id) else {
            return;
        };
        let Phase::Form(f) = &mut self.phase else {
            return;
        };
        if f.sending || f.resend_in > 0 {
            return;
        }
        let phone = f.account.read(cx).value().trim().to_string();
        let code = calling_code(&f.country.read(cx).value());
        if phone.is_empty() {
            f.error = Some(t!("login.phone_first").into_owned());
            cx.notify();
            return;
        }
        f.sending = true;
        f.error = None;
        f.notice = None;
        cx.notify();
        self._countdown = Some(cx.spawn_in(window, async move |this, cx| {
            let res = runtime::handle()
                .spawn(async move { provider.login_send_code(&phone, &code).await })
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r);
            let sent = this
                .update(cx, |v, cx| {
                    let Phase::Form(f) = &mut v.phase else {
                        return false;
                    };
                    f.sending = false;
                    cx.notify();
                    match res {
                        Ok(()) => {
                            f.resend_in = 60;
                            f.notice = Some(t!("login.code_sent").into_owned());
                            true
                        }
                        Err(e) => {
                            f.error = Some(e.to_string());
                            false
                        }
                    }
                })
                .unwrap_or(false);
            if !sent {
                return;
            }
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let more = this
                    .update(cx, |v, cx| {
                        let Phase::Form(f) = &mut v.phase else {
                            return false;
                        };
                        f.resend_in = f.resend_in.saturating_sub(1);
                        cx.notify();
                        f.resend_in > 0
                    })
                    .unwrap_or(false);
                if !more {
                    break;
                }
            }
        }));
    }

    fn submit_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.state.read(cx).provider(self.provider_id) else {
            return;
        };
        let method = self.method;
        let provider_id = self.provider_id;
        let Phase::Form(f) = &mut self.phase else {
            return;
        };
        if f.submitting {
            return;
        }
        let account = f.account.read(cx).value().trim().to_string();
        let secret = f.secret.read(cx).value().to_string();
        let country_code = calling_code(&f.country.read(cx).value());
        if account.is_empty() || secret.trim().is_empty() {
            f.error = Some(t!("login.fill_all").into_owned());
            cx.notify();
            return;
        }
        let credentials = if method == LoginMethod::Password {
            Credentials::Password {
                account,
                password: secret,
                country_code,
            }
        } else {
            Credentials::SmsCode {
                phone: account,
                code: secret.trim().to_string(),
                country_code,
            }
        };
        f.submitting = true;
        f.error = None;
        cx.notify();
        self._poll = Some(cx.spawn_in(window, async move |this, cx| {
            let res = runtime::handle()
                .spawn(async move { provider.login_with(&credentials).await })
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r);
            let _ = this.update_in(cx, |v, window, cx| match res {
                Ok(()) => {
                    v.state
                        .update(cx, |s, cx| s.on_login_confirmed(provider_id, cx));
                    window.close_dialog(cx);
                }
                Err(e) => {
                    if let Phase::Form(f) = &mut v.phase {
                        f.submitting = false;
                        f.error = Some(e.to_string());
                    }
                    cx.notify();
                }
            });
        }));
    }

    fn render_form(&self, f: &CredForm, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let sms = self.method == LoginMethod::SmsCode;
        let send_label = if f.sending {
            t!("login.sending_code").into_owned()
        } else if f.resend_in > 0 {
            t!("login.resend_in", seconds = f.resend_in).into_owned()
        } else {
            t!("login.send_code").into_owned()
        };
        let secret = if sms {
            Input::new(&f.secret)
        } else {
            Input::new(&f.secret).mask_toggle()
        };
        v_flex()
            .w_full()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(self.method.scan_hint(&self.provider_id.name())),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(
                        div().w(sz(84.)).flex_none().child(
                            Input::new(&f.country)
                                .prefix(div().text_color(theme.muted_foreground).child("+")),
                        ),
                    )
                    .child(div().flex_1().child(Input::new(&f.account))),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(div().flex_1().child(secret))
                    .when(sms, |d| {
                        d.child(
                            Button::new("login-send-code")
                                .outline()
                                .label(send_label)
                                .disabled(f.sending || f.resend_in > 0)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.send_code(window, cx)),
                                ),
                        )
                    }),
            )
            .when_some(f.notice.clone(), |d, n| {
                d.child(div().text_xs().text_color(theme.muted_foreground).child(n))
            })
            .when_some(f.error.clone(), |d, e| {
                d.child(div().text_xs().text_color(theme.danger).child(e))
            })
            .child(
                Button::new("login-submit")
                    .primary()
                    .w_full()
                    .label(if f.submitting {
                        t!("login.verifying_short")
                    } else {
                        t!("login.submit")
                    })
                    .disabled(f.submitting)
                    .on_click(cx.listener(|this, _, window, cx| this.submit_form(window, cx))),
            )
            .into_any_element()
    }
}

impl Render for LoginView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let method_tabs =
            (self.methods.len() > 1).then(|| {
                h_flex()
                    .p_1()
                    .gap_1()
                    .mb_4()
                    .rounded_full()
                    .bg(theme.secondary)
                    .children(self.methods.iter().copied().map(|m| {
                        let active = m == self.method;
                        div()
                            .id(SharedString::from(format!("login-method-{}", m.label())))
                            .px_4()
                            .py_1()
                            .rounded_full()
                            .text_sm()
                            .cursor_pointer()
                            .when(active, |d| {
                                d.bg(theme.background)
                                    .text_color(theme.foreground)
                                    .font_semibold()
                                    .shadow_xs()
                            })
                            .when(!active, |d| {
                                d.text_color(theme.muted_foreground)
                                    .hover(|d| d.text_color(theme.foreground))
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.switch_method(m, window, cx)
                            }))
                            .child(m.label())
                    }))
            });

        let body: AnyElement = match &self.phase {
            Phase::Form(f) => self.render_form(f, cx),
            Phase::Loading => div()
                .size(sz(220.))
                .flex()
                .items_center()
                .justify_center()
                .child(Spinner::new().large())
                .into_any_element(),
            Phase::ShowQr { visual, scanned } => {
                let qr: AnyElement = match visual {
                    QrVisual::Matrix { modules, width } => {
                        let cell = (200.0 / *width as f32).floor().max(3.0);
                        v_flex()
                            .p_3()
                            .bg(white())
                            .rounded_lg()
                            .children(modules.chunks(*width).map(|row| {
                                h_flex().children(row.iter().map(|&dark| {
                                    div().size(sz(cell)).when(dark, |d| d.bg(black()))
                                }))
                            }))
                            .into_any_element()
                    }
                    QrVisual::Image(image) => div()
                        .p_3()
                        .bg(white())
                        .rounded_lg()
                        .child(
                            img(image.clone())
                                .size(sz(200.))
                                .object_fit(ObjectFit::Contain),
                        )
                        .into_any_element(),
                };
                v_flex()
                    .items_center()
                    .gap_3()
                    .child(qr)
                    .child(div().text_sm().text_color(theme.muted_foreground).child(
                        match scanned {
                            Some(name) => t!("login.confirm_on_phone", name = name).into_owned(),
                            None => self.method.scan_hint(&self.provider_id.name()),
                        },
                    ))
                    .into_any_element()
            }
            Phase::ShowCookie {
                instructions,
                input,
                show_manual,
                webview_open,
                submitting,
                error,
                ..
            } => {
                let show_manual = *show_manual;
                let webview_open = *webview_open;
                let submitting = *submitting;
                let busy = webview_open || submitting;
                let instructions_lines: Vec<String> =
                    instructions.lines().map(str::to_string).collect();
                v_flex()
                    .w_full()
                    .gap_4()
                    .child(
                        v_flex()
                            .w_full()
                            .p_3()
                            .gap_1()
                            .rounded(theme.radius)
                            .bg(theme.secondary)
                            .children(instructions_lines.into_iter().map(|line| {
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(line)
                            })),
                    )
                    .child(
                        h_flex().w_full().gap_2().child(
                            Button::new("webview-login-launch")
                                .icon(lucide("external-link"))
                                .label(if webview_open {
                                    t!("login.waiting_window").into_owned()
                                } else if submitting {
                                    t!("login.verifying").into_owned()
                                } else {
                                    webview_login::web_login(self.provider_id)
                                        .map_or(t!("login.open_web").into_owned(), |w| w.button)
                                })
                                .primary()
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.launch_webview_login(window, cx)
                                })),
                        ),
                    )
                    .when_some(error.clone(), |d, err| {
                        d.child(div().text_xs().text_color(theme.danger).child(err))
                    })
                    .child(
                        div()
                            .id("toggle-manual-cookie")
                            .cursor_pointer()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .hover(|d| d.text_color(theme.foreground))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_manual_cookie(cx)))
                            .child(if show_manual {
                                t!("login.collapse_cookie")
                            } else {
                                t!("login.expand_cookie")
                            }),
                    )
                    .when(show_manual, |d| {
                        d.child(
                            v_flex().w_full().gap_3().child(Input::new(input)).child(
                                h_flex().w_full().justify_end().gap_2().child(
                                    Button::new("cookie-login-submit")
                                        .label(if submitting {
                                            t!("login.verifying_short")
                                        } else {
                                            t!("login.use_pasted_cookie")
                                        })
                                        .outline()
                                        .small()
                                        .disabled(busy)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit_cookie(window, cx)
                                        })),
                                ),
                            ),
                        )
                    })
                    .into_any_element()
            }
            Phase::ShowOAuth {
                input,
                show_manual,
                listening,
                submitting,
                error,
                ..
            } => {
                let show_manual = *show_manual;
                let listening = *listening;
                let submitting = *submitting;
                let instructions = t!(
                    "login.oauth_instructions",
                    provider = self.provider_id.name()
                )
                .into_owned();
                let instructions_lines: Vec<String> =
                    instructions.lines().map(str::to_string).collect();
                v_flex()
                    .w_full()
                    .gap_4()
                    .child(
                        v_flex()
                            .w_full()
                            .p_3()
                            .gap_1()
                            .rounded(theme.radius)
                            .bg(theme.secondary)
                            .children(instructions_lines.into_iter().map(|line| {
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(line)
                            })),
                    )
                    .child(
                        h_flex().w_full().gap_2().child(
                            Button::new("oauth-login-launch")
                                .icon(lucide("external-link"))
                                .label(if submitting {
                                    t!("login.verifying").into_owned()
                                } else {
                                    t!("login.oauth_open_browser").into_owned()
                                })
                                .primary()
                                .disabled(submitting)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.open_oauth_browser(cx)),
                                ),
                        ),
                    )
                    .when(listening && !submitting, |d| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(t!("login.oauth_waiting_callback")),
                        )
                    })
                    .when_some(error.clone(), |d, err| {
                        d.child(div().text_xs().text_color(theme.danger).child(err))
                    })
                    .child(
                        div()
                            .id("toggle-manual-oauth")
                            .cursor_pointer()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .hover(|d| d.text_color(theme.foreground))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_manual_cookie(cx)))
                            .child(if show_manual {
                                t!("login.oauth_collapse_manual")
                            } else {
                                t!("login.oauth_expand_manual")
                            }),
                    )
                    .when(show_manual, |d| {
                        d.child(
                            v_flex().w_full().gap_3().child(Input::new(input)).child(
                                h_flex().w_full().justify_end().gap_2().child(
                                    Button::new("oauth-login-submit")
                                        .label(if submitting {
                                            t!("login.verifying_short")
                                        } else {
                                            t!("login.oauth_submit_manual")
                                        })
                                        .outline()
                                        .small()
                                        .disabled(submitting)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit_oauth(window, cx)
                                        })),
                                ),
                            ),
                        )
                    })
                    .into_any_element()
            }
            Phase::Expired => self.retry(&t!("login.qr_expired"), cx),
            Phase::Failed(e) => {
                let msg = t!("login.failed", error = e).into_owned();
                self.retry(&msg, cx)
            }
        };
        v_flex()
            .w_full()
            .items_center()
            .py_4()
            .children(method_tabs)
            .child(body)
    }
}

impl LoginView {
    fn retry(&self, msg: &str, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .items_center()
            .gap_3()
            .py_8()
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(msg.to_string()),
            )
            .child(
                Button::new("qr-retry")
                    .primary()
                    .small()
                    .label(t!("common.retry"))
                    .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
            )
            .into_any_element()
    }
}

pub(crate) fn open_login_dialog(
    state: Entity<AppState>,
    provider_id: ProviderId,
    window: &mut Window,
    cx: &mut App,
) {
    let first = state
        .read(cx)
        .provider_caps(provider_id)
        .login_methods
        .first()
        .copied();
    let title = if matches!(first, Some(LoginMethod::Qr(_))) {
        t!("login.qr_title", provider = provider_id.name()).into_owned()
    } else {
        t!("login.title", provider = provider_id.name()).into_owned()
    };
    let width = match first {
        Some(LoginMethod::BrowserCookie | LoginMethod::OAuthPkce) => sz(460.),
        Some(LoginMethod::Password | LoginMethod::SmsCode) => sz(400.),
        _ => sz(360.),
    };
    let view = cx.new(|cx| LoginView::new(state, provider_id, window, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.title(title.clone()).w(width).child(view.clone())
    });
}

impl MonoApp {
    pub(crate) fn open_login(
        &mut self,
        provider_id: ProviderId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        open_login_dialog(self.state.clone(), provider_id, window, cx);
    }
}

fn oauth_callback_html(message: &str) -> String {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Mono</title>\
         <style>body{{font-family:system-ui,sans-serif;display:flex;align-items:center;\
         justify-content:center;min-height:100vh;margin:0;background:#111;color:#f5f5f5;}}\
         p{{font-size:15px;padding:24px 32px;border-radius:12px;background:#1c1c1e;}}</style>\
         </head><body><p>{message}</p></body></html>"
    )
}

async fn wait_oauth_callback(
    redirect_uri: &str,
    expected_state: &str,
    html_ok: &str,
    html_err: &str,
) -> anyhow::Result<String> {
    let parsed = Url::parse(redirect_uri)?;
    let host = parsed.host_str().unwrap_or("127.0.0.1");
    let port = parsed.port().unwrap_or(8898);
    let listener = TcpListener::bind((host, port)).await?;
    loop {
        let (mut stream, _) = listener.accept().await?;
        let mut reader = BufReader::new(&mut stream);
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).await? == 0 {
            continue;
        }
        // Drain remaining request headers so the browser receives our response cleanly.
        let mut hdr = String::new();
        loop {
            hdr.clear();
            let n = reader.read_line(&mut hdr).await?;
            if n == 0 || hdr == "\r\n" || hdr == "\n" {
                break;
            }
        }
        let target = request_line.split_whitespace().nth(1).unwrap_or("/");
        let full = format!("http://{host}:{port}{target}");
        let Ok(url) = Url::parse(&full) else {
            continue;
        };
        if url.path() == "/favicon.ico" {
            let _ = stream
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await;
            continue;
        }
        let mut code = None;
        let mut state = None;
        let mut error = None;
        for (k, v) in url.query_pairs() {
            match k.as_ref() {
                "code" if !v.is_empty() => code = Some(v.into_owned()),
                "state" if !v.is_empty() => state = Some(v.into_owned()),
                "error" if !v.is_empty() => error = Some(v.into_owned()),
                _ => {}
            }
        }
        if let Some(err) = error {
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                html_err.len(),
                html_err
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.flush().await;
            anyhow::bail!("{err}");
        }
        if let Some(c) = code {
            let state_ok = state.as_deref().is_none_or(|s| s == expected_state);
            let body = if state_ok { html_ok } else { html_err };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.flush().await;
            if !state_ok {
                anyhow::bail!("OAuth state mismatch");
            }
            return Ok(c);
        }
        let _ = stream
            .write_all(
                b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
    }
}

/// Open `url` directly in the user's default web browser, bypassing Windows
/// "Apps for Websites" URI interception (which otherwise redirects
/// `https://music.apple.com/` into the Microsoft Store Apple Music app).
fn open_in_web_browser(url: &str, cx: &mut Context<LoginView>) {
    #[cfg(windows)]
    {
        if try_spawn_windows_browser(url) {
            return;
        }
    }
    cx.open_url(url);
}

#[cfg(windows)]
fn try_spawn_windows_browser(url: &str) -> bool {
    use windows::Win32::System::Registry::{HKEY_CLASSES_ROOT, HKEY_CURRENT_USER};

    let cmd = read_reg_sz(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice",
        Some("ProgId"),
    )
    .and_then(|prog_id| {
        read_reg_sz(
            HKEY_CLASSES_ROOT,
            &format!(r"{prog_id}\shell\open\command"),
            None,
        )
    })
    .or_else(|| read_reg_sz(HKEY_CLASSES_ROOT, r"https\shell\open\command", None));

    let Some(cmd) = cmd else {
        return false;
    };
    let Some((exe, args)) = parse_browser_command(&cmd, url) else {
        return false;
    };
    match std::process::Command::new(&exe).args(&args).spawn() {
        Ok(_) => {
            log::debug!("opened login URL directly in browser: {exe}");
            true
        }
        Err(e) => {
            log::warn!("failed to launch browser {exe}: {e}; falling back to ShellExecute");
            false
        }
    }
}

#[cfg(windows)]
fn read_reg_sz(
    root: windows::Win32::System::Registry::HKEY,
    subkey: &str,
    value: Option<&str>,
) -> Option<String> {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::{HSTRING, PCWSTR};

    let sub = HSTRING::from(subkey);
    let val = value.map(HSTRING::from);
    let val_ptr = val.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr()));
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;

    let mut byte_len: u32 = 0;
    let rc = unsafe { RegGetValueW(root, &sub, val_ptr, flags, None, None, Some(&mut byte_len)) };
    if rc != ERROR_SUCCESS || byte_len < 2 {
        return None;
    }
    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    let rc = unsafe {
        RegGetValueW(
            root,
            &sub,
            val_ptr,
            flags,
            None,
            Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
            Some(&mut byte_len),
        )
    };
    if rc != ERROR_SUCCESS {
        return None;
    }
    let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..nul]);
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Parse a Windows `shell\open\command` template (e.g. Chrome/Edge/Firefox)
/// into `(executable, args)` with `%1` substituted by `url`.
fn parse_browser_command(template: &str, url: &str) -> Option<(String, Vec<String>)> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut has_token = false;

    for ch in template.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                has_token = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if has_token {
                    tokens.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            c => {
                cur.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        tokens.push(cur);
    }

    let mut iter = tokens.into_iter();
    let exe = iter.next().filter(|s| !s.is_empty())?;
    let mut replaced = false;
    let mut args = Vec::new();
    for tok in iter {
        if tok.contains("%1") {
            args.push(tok.replace("%1", url));
            replaced = true;
        } else if tok == "%*" || tok == "%L" || tok == "%l" {
            args.push(url.to_string());
            replaced = true;
        } else {
            args.push(tok);
        }
    }
    if !replaced {
        args.push(url.to_string());
    }
    Some((exe, args))
}

#[cfg(test)]
mod tests {
    use super::parse_browser_command;

    #[test]
    fn parses_chrome_edge_and_firefox_browser_commands() {
        let (exe, args) = parse_browser_command(
            r#""C:\Program Files\Google\Chrome\Application\chrome.exe" --single-argument %1"#,
            "https://music.apple.com/",
        )
        .unwrap();
        assert_eq!(
            exe,
            r"C:\Program Files\Google\Chrome\Application\chrome.exe"
        );
        assert_eq!(args, vec!["--single-argument", "https://music.apple.com/"]);

        let (exe, args) = parse_browser_command(
            r#""C:\Program Files\Mozilla Firefox\firefox.exe" -osint -url "%1""#,
            "https://music.apple.com/",
        )
        .unwrap();
        assert_eq!(exe, r"C:\Program Files\Mozilla Firefox\firefox.exe");
        assert_eq!(args, vec!["-osint", "-url", "https://music.apple.com/"]);

        let (exe, args) =
            parse_browser_command(r#""C:\Browser\browser.exe""#, "https://music.apple.com/")
                .unwrap();
        assert_eq!(exe, r"C:\Browser\browser.exe");
        assert_eq!(args, vec!["https://music.apple.com/"]);
    }
}
