//! Login dialog: QR codes (NetEase text QR, QQ / WeChat PNGs). Browser
//! (OAuth PKCE) sign-in is listed but greyed out until a platform needs it.

use std::sync::Arc;
use std::time::Duration;

#[allow(unused_imports)]
use super::widgets::sz;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Sizable as _, StyledExt as _, WindowExt as _};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{LoginChallenge, LoginMethod, LoginStatus, ProviderId, QrImage, QrVariant};
use qrcode::{Color, QrCode};

use super::MonoApp;
use crate::runtime;
use crate::state::AppState;

enum QrVisual {
    Matrix { modules: Vec<bool>, width: usize },
    Png(Arc<Image>),
}

enum Phase {
    Loading,
    Show {
        visual: QrVisual,
        scanned: Option<String>,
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
            .iter()
            .copied()
            .find(|m| matches!(m, LoginMethod::Qr(_)))
            .unwrap_or(LoginMethod::Qr(QrVariant::App));
        let mut this = Self {
            state,
            provider_id,
            methods,
            method,
            phase: Phase::Loading,
            _poll: None,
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

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.phase = Phase::Loading;
        let Some(provider) = self.state.read(cx).provider(self.provider_id) else {
            self.phase = Phase::Failed(format!("{} 暂未支持登录", self.provider_id.name()));
            return;
        };
        let provider_id = self.provider_id;
        let method = self.method;
        if method == LoginMethod::OAuthPkce {
            self.phase = Phase::Failed("浏览器登录即将支持".into());
            return;
        }
        self._poll = Some(cx.spawn_in(window, async move |this, cx| {
            let p = provider.clone();
            let created = runtime::handle()
                .spawn(async move { p.login_start(method).await })
                .await;
            let challenge = match created {
                Ok(Ok(c @ LoginChallenge::Qr { .. })) => c,
                Ok(Ok(LoginChallenge::OAuth { .. })) => {
                    let _ = this.update(cx, |v, cx| {
                        v.phase = Phase::Failed("浏览器登录即将支持".into());
                        cx.notify();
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
                QrImage::Png(bytes) => {
                    QrVisual::Png(Arc::new(Image::from_bytes(ImageFormat::Png, bytes)))
                }
            };
            let _ = this.update(cx, |v, cx| {
                v.phase = Phase::Show {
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
                            if let Phase::Show { scanned, .. } = &mut v.phase {
                                *scanned = Some(nickname.unwrap_or_else(|| "已扫码".into()));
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
                        let soon = m == LoginMethod::OAuthPkce;
                        div()
                            .id(SharedString::from(format!("login-method-{}", m.label())))
                            .px_4()
                            .py_1()
                            .rounded_full()
                            .text_sm()
                            .when(!soon, |d| d.cursor_pointer())
                            .when(active, |d| {
                                d.bg(theme.background)
                                    .text_color(theme.foreground)
                                    .font_semibold()
                                    .shadow_xs()
                            })
                            .when(!active && !soon, |d| {
                                d.text_color(theme.muted_foreground)
                                    .hover(|d| d.text_color(theme.foreground))
                            })
                            .when(soon, |d| d.text_color(theme.muted_foreground.opacity(0.5)))
                            .when(!soon, |d| {
                                d.on_click(cx.listener(move |this, _, window, cx| {
                                    this.switch_method(m, window, cx)
                                }))
                            })
                            .child(if soon {
                                format!("{}（即将支持）", m.label())
                            } else {
                                m.label().to_string()
                            })
                    }))
            });

        let body: AnyElement = match &self.phase {
            Phase::Loading => div()
                .size(sz(220.))
                .flex()
                .items_center()
                .justify_center()
                .child(Spinner::new().large())
                .into_any_element(),
            Phase::Show { visual, scanned } => {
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
                    QrVisual::Png(image) => div()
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
                            Some(name) => format!("{name}，请在手机上确认登录"),
                            None => self.method.scan_hint(self.provider_id.name()),
                        },
                    ))
                    .into_any_element()
            }
            Phase::Expired => self.retry("二维码已过期", cx),
            Phase::Failed(e) => self.retry(&format!("登录失败：{e}"), cx),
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
                    .label("刷新二维码")
                    .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
            )
            .into_any_element()
    }
}

impl MonoApp {
    pub(crate) fn open_login(
        &mut self,
        provider_id: ProviderId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.clone();
        let view = cx.new(|cx| LoginView::new(state, provider_id, window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(format!("扫码登录{}", provider_id.name()))
                .w(sz(360.))
                .child(view.clone())
        });
    }
}
