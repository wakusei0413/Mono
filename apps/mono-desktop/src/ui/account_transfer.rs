//! "Sync to phone": the current account as a QR code for Mono on Android.
//! The code is the session itself, so it is only on screen for a short time.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use mono_core::ProviderId;
use qrcode::{Color, EcLevel, QrCode};
use rust_i18n::t;

use super::widgets::sz;
use crate::state::AppState;

const VISIBLE_SECONDS: u32 = 60;
/// Light modules around the code that scanners need.
const QUIET_ZONE: usize = 4;

struct Matrix {
    width: usize,
    modules: Vec<bool>,
}

impl Matrix {
    fn encode(text: &str) -> Option<Self> {
        // The lowest correction level keeps the modules as large as possible.
        let code = QrCode::with_error_correction_level(text, EcLevel::L).ok()?;
        Some(Self {
            width: code.width(),
            modules: code
                .to_colors()
                .into_iter()
                .map(|c| c == Color::Dark)
                .collect(),
        })
    }

    /// Paint on whole device pixels, merging dark runs of a row.
    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        let scale = window.scale_factor();
        let snap = |v: f32| (v * scale).round() / scale;
        let side = f32::from(bounds.size.width.min(bounds.size.height));
        let total = (self.width + QUIET_ZONE * 2) as f32;
        let module = ((side * scale / total).floor() / scale).max(1. / scale);
        let inset = (side - module * self.width as f32) / 2.;
        let left = snap(f32::from(bounds.origin.x) + inset);
        let top = snap(f32::from(bounds.origin.y) + inset);
        for (y, row) in self.modules.chunks(self.width).enumerate() {
            let mut x = 0;
            for run in row.chunk_by(|a, b| a == b) {
                if run[0] {
                    window.paint_quad(fill(
                        Bounds {
                            origin: point(
                                px(left + x as f32 * module),
                                px(top + y as f32 * module),
                            ),
                            size: size(px(run.len() as f32 * module), px(module)),
                        },
                        black(),
                    ));
                }
                x += run.len();
            }
        }
    }
}

struct TransferView {
    state: Entity<AppState>,
    provider: ProviderId,
    code: Option<Rc<Matrix>>,
    seconds: u32,
    failed: bool,
    countdown: Option<Task<()>>,
}

impl TransferView {
    fn new(state: Entity<AppState>, provider: ProviderId, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            state,
            provider,
            code: None,
            seconds: 0,
            failed: false,
            countdown: None,
        };
        this.show(cx);
        this
    }

    fn show(&mut self, cx: &mut Context<Self>) {
        self.code = self
            .state
            .read(cx)
            .export_account(self.provider)
            .and_then(|payload| Matrix::encode(&payload))
            .map(Rc::new);
        self.failed = self.code.is_none();
        self.seconds = VISIBLE_SECONDS;
        cx.notify();
        if self.failed {
            return;
        }
        self.countdown = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let running = this.update(cx, |v, cx| {
                    v.seconds = v.seconds.saturating_sub(1);
                    if v.seconds == 0 {
                        v.code = None;
                    }
                    cx.notify();
                    v.seconds > 0
                });
                if !running.unwrap_or(false) {
                    return;
                }
            }
        }));
    }
}

impl Render for TransferView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, warning) = (theme.muted_foreground, theme.warning);
        let card = div()
            .size(sz(430.))
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .rounded(theme.radius_lg);
        let card = match self.code.clone() {
            Some(code) => card.bg(white()).child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| code.paint(bounds, window),
                )
                .size_full(),
            ),
            None => card
                .bg(theme.secondary)
                .child(div().text_sm().text_color(muted).child(if self.failed {
                    t!("accounts.transfer_failed")
                } else {
                    t!("accounts.transfer_hidden")
                }))
                .child(
                    Button::new("transfer-show")
                        .primary()
                        .label(t!("accounts.transfer_show"))
                        .on_click(cx.listener(|this, _, _, cx| this.show(cx))),
                ),
        };
        // Side by side: the accounts window is wide but not tall.
        h_flex().items_start().gap_5().child(card).child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_4()
                .text_sm()
                .child(t!("accounts.transfer_steps"))
                .child(
                    div()
                        .text_color(warning)
                        .child(t!("accounts.transfer_warning")),
                )
                .children(self.code.is_some().then(|| {
                    div()
                        .text_color(muted)
                        .child(t!("accounts.transfer_seconds", seconds = self.seconds))
                })),
        )
    }
}

pub(super) fn open_transfer_dialog(
    state: Entity<AppState>,
    provider: ProviderId,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| TransferView::new(state, provider, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(t!("accounts.transfer_title").into_owned())
            .w(sz(720.))
            .child(view.clone())
    });
}
