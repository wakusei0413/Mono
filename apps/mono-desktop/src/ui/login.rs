//! QR-code login dialog (scan with the NetEase Cloud Music mobile app).

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Sizable as _, WindowExt as _};
#[allow(unused_imports)]
use gpui_kit::component::{Disableable as _, h_flex, v_flex};
use gpui_kit::*;
use mono_core::{MusicProvider, QrStatus};
use qrcode::{Color, QrCode};

use super::MonoApp;
use crate::runtime;
use crate::state::AppState;

enum Phase {
    Loading,
    Show {
        modules: Vec<bool>,
        width: usize,
        scanned: Option<String>,
    },
    Expired,
    Failed(String),
}

pub struct LoginView {
    state: Entity<AppState>,
    phase: Phase,
    _poll: Option<Task<()>>,
}

impl LoginView {
    fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            state,
            phase: Phase::Loading,
            _poll: None,
        };
        this.start(window, cx);
        this
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.phase = Phase::Loading;
        let provider = self.state.read(cx).provider();
        self._poll = Some(cx.spawn_in(window, async move |this, cx| {
            let p = provider.clone();
            let created = runtime::handle()
                .spawn(async move { p.qr_login_create().await })
                .await;
            let qr = match created {
                Ok(Ok(qr)) => qr,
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
            log::info!("qr login key created");
            let Ok(code) = QrCode::new(qr.url.as_bytes()) else {
                return;
            };
            let width = code.width();
            let modules = code
                .to_colors()
                .into_iter()
                .map(|c| c == Color::Dark)
                .collect();
            let _ = this.update(cx, |v, cx| {
                v.phase = Phase::Show {
                    modules,
                    width,
                    scanned: None,
                };
                cx.notify();
            });

            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                log::debug!("qr login poll");
                let p = provider.clone();
                let key = qr.key.clone();
                let status = runtime::handle()
                    .spawn(async move { p.qr_login_check(&key).await })
                    .await;
                let status = match status {
                    Ok(Ok(s)) => s,
                    _ => continue,
                };
                let done = this.update_in(cx, |v, window, cx| {
                    match status {
                        QrStatus::Waiting => {}
                        QrStatus::Scanned { nickname } => {
                            if let Phase::Show { scanned, .. } = &mut v.phase {
                                *scanned = Some(nickname.unwrap_or_else(|| "已扫码".into()));
                            }
                        }
                        QrStatus::Confirmed => {
                            v.state.update(cx, |s, cx| s.on_login_confirmed(cx));
                            window.close_dialog(cx);
                            return true;
                        }
                        QrStatus::Expired => {
                            v.phase = Phase::Expired;
                            cx.notify();
                            return true;
                        }
                        QrStatus::Failed(e) => {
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
        let body: AnyElement =
            match &self.phase {
                Phase::Loading => div()
                    .size(px(220.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Spinner::new().large())
                    .into_any_element(),
                Phase::Show {
                    modules,
                    width,
                    scanned,
                } => {
                    let cell = (200.0 / *width as f32).floor().max(3.0);
                    let qr =
                        v_flex().p_3().bg(white()).rounded_lg().children(
                            modules.chunks(*width).map(|row| {
                                h_flex().children(row.iter().map(|&dark| {
                                    div().size(px(cell)).when(dark, |d| d.bg(black()))
                                }))
                            }),
                        );
                    v_flex()
                        .items_center()
                        .gap_3()
                        .child(qr)
                        .child(div().text_sm().text_color(theme.muted_foreground).child(
                            match scanned {
                                Some(name) => format!("{name}，请在手机上确认登录"),
                                None => "打开网易云音乐 App，扫码登录".to_string(),
                            },
                        ))
                        .into_any_element()
                }
                Phase::Expired => self.retry("二维码已过期", cx),
                Phase::Failed(e) => self.retry(&format!("获取二维码失败：{e}"), cx),
            };
        v_flex().w_full().items_center().py_4().child(body)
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

use gpui_kit::prelude::FluentBuilder as _;

impl MonoApp {
    pub(super) fn open_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.clone();
        let view = cx.new(|cx| LoginView::new(state, window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title("扫码登录网易云音乐")
                .w(px(360.))
                .child(view.clone())
        });
    }
}
