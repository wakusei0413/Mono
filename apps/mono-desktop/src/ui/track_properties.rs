//! Track Properties dialog (local file metadata, ReplayGain, CUE range, audio specs)
//! and live interactive Signal Path & Audio Output Control Center.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Selectable as _, Sizable as _, StyledExt as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_audio::{AudioSignalPath, EQ_PRESETS, OutputMode};
use mono_core::{ProviderId, ReplayGainMode, Track, format_duration};
use rust_i18n::t;

use crate::state::{AppState, LocalTakeoverInfo};

use super::MonoApp;
use super::widgets::{cover, lucide, provider_icon, sz};

const CROSSFADE_OPTIONS: [u32; 6] = [0, 2_000, 4_000, 6_000, 8_000, 12_000];

pub(super) fn format_sample_rate(hz: u32) -> String {
    if hz == 0 {
        return "-".into();
    }
    if hz.is_multiple_of(1000) {
        format!("{} kHz", hz / 1000)
    } else {
        format!("{:.1} kHz", hz as f64 / 1000.0)
    }
}

pub(super) fn format_sample_rate_short(hz: u32) -> String {
    if hz == 0 {
        return String::new();
    }
    if hz.is_multiple_of(1000) {
        format!("{}k", hz / 1000)
    } else {
        format!("{:.1}k", hz as f64 / 1000.0)
    }
}

pub(super) fn format_bitrate(raw: u64) -> String {
    if raw == 0 {
        return "-".into();
    }
    let kbps = if raw >= 10_000 { raw / 1000 } else { raw };
    format!("{kbps} kbps")
}

pub(super) fn format_file_size(bytes: u64) -> String {
    if bytes == 0 {
        return "-".into();
    }
    const MB: f64 = 1024.0 * 1024.0;
    const KB: f64 = 1024.0;
    if bytes as f64 >= MB {
        format!("{:.2} MB", bytes as f64 / MB)
    } else if bytes as f64 >= KB {
        format!("{:.1} KB", bytes as f64 / KB)
    } else {
        format!("{bytes} B")
    }
}

pub(super) fn format_channels(ch: u16) -> String {
    match ch {
        1 => t!("signal_path.channels_mono").into_owned(),
        2 => t!("signal_path.channels_stereo").into_owned(),
        n => t!("signal_path.channels_multi", count = n).into_owned(),
    }
}

pub(super) fn replay_gain_mode_label(mode: ReplayGainMode) -> String {
    match mode {
        ReplayGainMode::Off => t!("common.off").into_owned(),
        ReplayGainMode::Track => t!("settings.rg_track").into_owned(),
        ReplayGainMode::Album => t!("settings.rg_album").into_owned(),
    }
}

pub(super) fn replay_gain_short_label(mode: ReplayGainMode) -> String {
    match mode {
        ReplayGainMode::Off => t!("signal_path.rg_short_off").into_owned(),
        ReplayGainMode::Track => t!("signal_path.rg_short_track").into_owned(),
        ReplayGainMode::Album => t!("signal_path.rg_short_album").into_owned(),
    }
}

pub(super) fn eq_preset_label(id: &str) -> String {
    match id {
        "flat" => t!("settings.eq_preset_flat").into_owned(),
        "harman" => t!("settings.eq_preset_harman").into_owned(),
        "vocal" => t!("settings.eq_preset_vocal").into_owned(),
        "bass" => t!("settings.eq_preset_bass").into_owned(),
        "acg" => t!("settings.eq_preset_acg").into_owned(),
        "classical" => t!("settings.eq_preset_classical").into_owned(),
        "late_night" => t!("settings.eq_preset_late_night").into_owned(),
        other => other.to_string(),
    }
}

/// Compact pill text shown on the player bar next to the quality selector.
pub(super) fn signal_path_short_badge(
    sp: &AudioSignalPath,
    takeover: Option<&LocalTakeoverInfo>,
) -> String {
    if sp.bit_perfect {
        return if sp.output_mode == OutputMode::Asio {
            "ASIO BP".into()
        } else {
            "BP".into()
        };
    }
    if sp.output_mode == OutputMode::Asio {
        return "ASIO".into();
    }
    if let Some(sr) = sp.source_sample_rate {
        let rate = format_sample_rate_short(sr);
        if let Some(bd) = sp.source_bit_depth {
            return format!("{rate}/{bd}b");
        }
        return rate;
    }
    if takeover.is_some() {
        return t!("signal_path.local_short").into_owned();
    }
    sp.source_format
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_uppercase())
        .unwrap_or_else(|| "PCM".into())
}

fn kv_row(label: impl Into<String>, value: impl Into<String>, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .min_w_0()
        .justify_between()
        .gap_4()
        .py_1()
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label.into()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_right()
                .text_xs()
                .font_medium()
                .truncate()
                .child(value.into()),
        )
}

/// One row inside the unified Signal Path timeline card: continuous vertical rail
/// on the left, concise stage readout in the middle, and live inline controls on the right.
#[allow(clippy::too_many_arguments)]
fn signal_row(
    dot_color: Hsla,
    is_first: bool,
    is_last: bool,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    subtitle_accent: Option<Hsla>,
    right: AnyElement,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    let rail = theme.border;
    let muted = theme.muted_foreground;

    h_flex()
        .w_full()
        .min_w_0()
        .px_3p5()
        .gap_3()
        .items_stretch()
        .when(!is_last, |d| d.border_b_1().border_color(theme.border.opacity(0.55)))
        // Left continuous signal rail with centered status node
        .child(
            v_flex()
                .w(sz(16.))
                .flex_none()
                .items_center()
                .child(
                    div()
                        .w(sz(1.5))
                        .flex_1()
                        .when(!is_first, |d| d.bg(rail)),
                )
                .child(
                    div()
                        .size(sz(8.))
                        .flex_none()
                        .rounded_full()
                        .bg(dot_color),
                )
                .child(
                    div()
                        .w(sz(1.5))
                        .flex_1()
                        .when(!is_last, |d| d.bg(rail)),
                ),
        )
        // Middle: title + compact technical readout
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .py_2p5()
                .justify_center()
                .gap_0p5()
                .child(
                    div()
                        .text_sm()
                        .font_medium()
                        .truncate()
                        .child(title.into()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(subtitle_accent.unwrap_or(muted))
                        .truncate()
                        .child(subtitle.into()),
                ),
        )
        // Right: inline live control
        .child(
            h_flex()
                .flex_none()
                .py_2()
                .items_center()
                .child(right),
        )
}

fn format_crossfade_short(ms: u32) -> String {
    if ms == 0 {
        t!("signal_path.gapless_short").into_owned()
    } else if ms.is_multiple_of(1000) {
        format!("{}s", ms / 1000)
    } else {
        format!("{:.1}s", ms as f32 / 1000.0)
    }
}

fn is_lossless_format(sp: &AudioSignalPath) -> bool {
    matches!(
        sp.source_format
            .as_deref()
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("flac" | "wav" | "alac" | "aiff" | "ape" | "wv" | "dsf" | "dff")
    )
}

/// Live, reactive Signal Path & Audio Output Control Center rendered inside a dialog.
struct SignalPathView {
    state: Entity<AppState>,
    app: Entity<MonoApp>,
    _sub: Subscription,
}

impl SignalPathView {
    fn new(
        state: Entity<AppState>,
        app: Entity<MonoApp>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let sub = cx.observe_in(&state, window, |_, _, _, cx| cx.notify());
        Self {
            state,
            app,
            _sub: sub,
        }
    }
}

impl Render for SignalPathView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let s = self.state.read(cx);
        let sp = s.status.signal_path.clone();
        let takeover = s.current_takeover.clone();
        let track = s.current_track().cloned();
        let rg_mode = s.settings.replay_gain_mode;
        let eq_cfg = s.settings.eq.clone();
        let speed = s.settings.speed;
        let crossfade_ms = s.settings.crossfade_ms;
        let output_mode_req = s.settings.output_mode;
        let wasapi_supported = mono_audio::supports_wasapi_exclusive();
        let asio_supported = mono_audio::supports_asio();
        let volume = s.settings.volume;
        let output_choice = s.settings.output_device.clone();
        let asio_choice = s.settings.asio_device.clone();
        let active_device = s.active_output_device();

        // Semantic audiophile palette (calm studio blue for active DSP, never red!)
        let emerald = theme.success;
        let dsp_blue = hsla(211. / 360., 0.85, 0.52, 1.0);
        let amber = theme.warning;
        let muted = theme.muted_foreground;

        let is_exclusive = sp.output_mode.is_exclusive();
        let speed_active = (speed - 1.0).abs() >= 0.01;
        let volume_attenuated = is_exclusive
            && !sp.bit_perfect
            && sp.source_sample_rate.is_some()
            && !sp.resampled
            && !sp.eq_active
            && !sp.speed_active
            && sp.replay_gain_db.is_none()
            && sp.crossfade_ms == 0
            && volume < 0.995;

        let already_direct = (!(wasapi_supported || asio_supported)
            || output_mode_req.is_exclusive())
            && rg_mode == ReplayGainMode::Off
            && !eq_cfg.enabled
            && !speed_active
            && crossfade_ms == 0;

        // Top verdict & colors
        let (verdict_dot, verdict_title, hero_bg, hero_border) = if sp.bit_perfect {
            let title = if sp.output_mode == OutputMode::Asio {
                t!("signal_path.verdict_asio_bit_perfect").into_owned()
            } else {
                t!("signal_path.verdict_bit_perfect").into_owned()
            };
            (emerald, title, emerald.opacity(0.08), emerald.opacity(0.32))
        } else if is_exclusive {
            let title = if sp.output_mode == OutputMode::Asio {
                t!("signal_path.verdict_asio_dsp").into_owned()
            } else {
                t!("signal_path.verdict_exclusive_dsp").into_owned()
            };
            (dsp_blue, title, dsp_blue.opacity(0.08), dsp_blue.opacity(0.30))
        } else if sp.resampled {
            (
                amber,
                t!("signal_path.verdict_shared_resampled").into_owned(),
                amber.opacity(0.09),
                amber.opacity(0.32),
            )
        } else {
            (
                muted,
                t!("signal_path.verdict_shared").into_owned(),
                theme.secondary.opacity(0.55),
                theme.border,
            )
        };

        // Compact flow line: "FLAC 44.1 kHz  →  48 kHz · Float 32-bit"
        let src_flow = {
            let mut parts: Vec<String> = Vec::new();
            if let Some(fmt) = sp.source_format.as_deref().filter(|f| !f.is_empty()) {
                parts.push(fmt.to_ascii_uppercase());
            }
            if let Some(sr) = sp.source_sample_rate {
                let rate = format_sample_rate(sr);
                if let Some(bd) = sp.source_bit_depth {
                    parts.push(format!("{rate}/{bd}-bit"));
                } else {
                    parts.push(rate);
                }
            }
            parts.join(" ")
        };
        let out_flow = {
            let mut parts: Vec<String> = Vec::new();
            if let Some(sr) = sp.output_sample_rate {
                parts.push(format_sample_rate(sr));
            }
            if let Some(fmt) = sp.output_sample_format.as_deref().filter(|f| !f.is_empty()) {
                parts.push(fmt.to_string());
            } else if let Some(bd) = sp.output_bit_depth {
                parts.push(format!("{bd}-bit"));
            }
            parts.join(" · ")
        };

        // ---- Row 1: Source ----
        let src_sub = {
            let mut parts: Vec<String> = Vec::new();
            if let Some(fmt) = sp.source_format.as_deref().filter(|f| !f.is_empty()) {
                parts.push(fmt.to_ascii_uppercase());
            }
            if let Some(sr) = sp.source_sample_rate {
                let mut r = format_sample_rate(sr);
                if let Some(bd) = sp.source_bit_depth {
                    r = format!("{r} / {bd}-bit");
                }
                parts.push(r);
            }
            if let Some(ch) = sp.source_channels {
                parts.push(format_channels(ch));
            }
            if let Some(kbps) = sp.source_bitrate_kbps {
                parts.push(format!("{kbps} kbps"));
            }
            if parts.is_empty() {
                t!("signal_path.idle").into_owned()
            } else {
                parts.join(" · ")
            }
        };
        let src_dot = if takeover.is_some() || is_lossless_format(&sp) {
            emerald
        } else if sp.source_sample_rate.is_some() {
            dsp_blue
        } else {
            muted
        };
        let src_right: AnyElement = if takeover.is_some() {
            Tag::success()
                .xsmall()
                .child(t!("signal_path.takeover_badge"))
                .into_any_element()
        } else if let Some(tr) = &track {
            let pid = tr.key.provider;
            h_flex()
                .gap_1p5()
                .items_center()
                .px_2()
                .py_1()
                .rounded(theme.radius)
                .bg(theme.secondary.opacity(0.65))
                .child(provider_icon(pid).size(sz(12.)).text_color(rgb(pid.color())))
                .child(div().text_xs().text_color(muted).child(pid.name()))
                .into_any_element()
        } else {
            div().into_any_element()
        };

        // ---- Row 2: ReplayGain (interactive 3-way pill) ----
        let (rg_dot, rg_sub) = match sp.replay_gain_db {
            Some(db) => (
                dsp_blue,
                format!("{db:+.2} dB · {}", replay_gain_mode_label(rg_mode)),
            ),
            None if rg_mode == ReplayGainMode::Off => {
                (emerald, t!("signal_path.bypass_clean").into_owned())
            }
            None => (
                emerald,
                t!(
                    "signal_path.rg_no_tag",
                    mode = replay_gain_mode_label(rg_mode)
                )
                .into_owned(),
            ),
        };
        let rg_control = h_flex()
            .p(sz(2.))
            .gap(sz(2.))
            .rounded(theme.radius)
            .bg(theme.secondary.opacity(0.75))
            .children(ReplayGainMode::ALL.into_iter().map(|mode| {
                let state = self.state.clone();
                let selected = rg_mode == mode;
                let key = match mode {
                    ReplayGainMode::Off => "off",
                    ReplayGainMode::Track => "track",
                    ReplayGainMode::Album => "album",
                };
                Button::new(SharedString::from(format!("sp-rg-{key}")))
                    .xsmall()
                    .label(replay_gain_short_label(mode))
                    .selected(selected)
                    .when(selected, |b| b.outline().bg(theme.background))
                    .when(!selected, |b| b.ghost().text_color(muted))
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_replay_gain_mode(mode, cx));
                    })
            }))
            .into_any_element();

        // ---- Row 3: Parametric EQ (interactive preset + on/off) ----
        let active_bands = eq_cfg
            .bands
            .iter()
            .filter(|b| b.gain_db.abs() > 0.01)
            .count();
        let preset_name = eq_cfg
            .preset
            .as_deref()
            .map(eq_preset_label)
            .unwrap_or_else(|| t!("signal_path.eq_custom").into_owned());
        let (eq_dot, eq_sub) = if sp.eq_active {
            (
                dsp_blue,
                t!(
                    "signal_path.eq_active_compact",
                    preset = preset_name,
                    bands = active_bands,
                    preamp = format!("{:+.1}", eq_cfg.preamp_db)
                )
                .into_owned(),
            )
        } else if eq_cfg.enabled {
            (emerald, t!("signal_path.eq_flat_active").into_owned())
        } else {
            (emerald, t!("signal_path.bypass_clean").into_owned())
        };
        let eq_control = {
            let state_preset = self.state.clone();
            let state_toggle = self.state.clone();
            let cur_preset = eq_cfg.preset.clone();
            let eq_on = eq_cfg.enabled;
            h_flex()
                .gap_1p5()
                .items_center()
                .child(
                    Button::new("sp-eq-preset")
                        .xsmall()
                        .outline()
                        .label(preset_name)
                        .dropdown_menu_with_anchor(Anchor::BottomRight, move |mut menu, _, _| {
                            for p in EQ_PRESETS {
                                let st = state_preset.clone();
                                let id = p.id;
                                menu = menu.item(
                                    PopupMenuItem::new(eq_preset_label(id))
                                        .checked(cur_preset.as_deref() == Some(id))
                                        .on_click(move |_, _, cx| {
                                            st.update(cx, |s, cx| {
                                                s.apply_eq_preset(id, cx);
                                                if id != "flat" {
                                                    s.set_eq_enabled(true, cx);
                                                }
                                            });
                                        }),
                                );
                            }
                            menu
                        }),
                )
                .child(
                    Button::new("sp-eq-toggle")
                        .xsmall()
                        .label(if eq_on {
                            t!("common.on")
                        } else {
                            t!("settings.eq_bypass")
                        })
                        .when(eq_on, |b| {
                            b.outline()
                                .border_color(dsp_blue.opacity(0.6))
                                .text_color(dsp_blue)
                        })
                        .when(!eq_on, |b| b.ghost().text_color(muted))
                        .on_click(move |_, _, cx| {
                            state_toggle.update(cx, |s, cx| s.set_eq_enabled(!eq_on, cx));
                        }),
                )
                .into_any_element()
        };

        // ---- Row 4: Gapless / Crossfade & Speed (interactive) ----
        let engine_dot = if speed_active || crossfade_ms > 0 {
            dsp_blue
        } else {
            emerald
        };
        let engine_sub = {
            let trans = if crossfade_ms > 0 {
                t!(
                    "signal_path.crossfade_desc",
                    secs = format!("{:.1}", crossfade_ms as f32 / 1000.0)
                )
                .into_owned()
            } else {
                t!("signal_path.gapless_desc").into_owned()
            };
            if speed_active {
                format!("{trans} · {speed:.2}x")
            } else {
                trans
            }
        };
        let engine_control = {
            let state_xf = self.state.clone();
            let state_sp = self.state.clone();
            h_flex()
                .gap_1p5()
                .items_center()
                .when(speed_active, |h| {
                    h.child(
                        Button::new("sp-reset-speed")
                            .xsmall()
                            .outline()
                            .label(format!("{speed:.2}x → 1x"))
                            .on_click(move |_, _, cx| {
                                state_sp.update(cx, |s, cx| s.set_speed(1.0, cx));
                            }),
                    )
                })
                .child(
                    Button::new("sp-crossfade-pick")
                        .xsmall()
                        .outline()
                        .label(format_crossfade_short(crossfade_ms))
                        .dropdown_menu_with_anchor(Anchor::BottomRight, move |mut menu, _, _| {
                            for ms in CROSSFADE_OPTIONS {
                                let st = state_xf.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(format_crossfade_short(ms))
                                        .checked(crossfade_ms == ms)
                                        .on_click(move |_, _, cx| {
                                            st.update(cx, |s, cx| s.set_crossfade_ms(ms, cx));
                                        }),
                                );
                            }
                            menu
                        }),
                )
                .into_any_element()
        };

        // ---- Row 5: Hardware Output & Device Picker (interactive) ----
        let out_title = match sp.output_mode {
            OutputMode::Asio => t!("signal_path.mode_asio").into_owned(),
            OutputMode::WasapiExclusive => t!("signal_path.mode_exclusive").into_owned(),
            OutputMode::Shared => t!("signal_path.mode_shared").into_owned(),
        };
        let out_dot = if sp.bit_perfect {
            emerald
        } else if sp.resampled {
            amber
        } else if is_exclusive {
            dsp_blue
        } else {
            muted
        };
        let out_sub = if out_flow.is_empty() {
            t!("signal_path.idle").into_owned()
        } else if sp.resampled {
            format!("{out_flow} · {}", t!("signal_path.resampled"))
        } else {
            out_flow.clone()
        };
        let output_control: AnyElement = if output_mode_req == OutputMode::Asio {
            let state_dev = self.state.clone();
            let state_panel = self.state.clone();
            let current_asio = asio_choice.clone();
            let asio_btn_label = if sp.output_mode == OutputMode::Asio {
                active_device
                    .clone()
                    .or_else(|| asio_choice.clone())
                    .unwrap_or_else(|| t!("settings.asio_device_auto").into_owned())
            } else {
                asio_choice
                    .clone()
                    .unwrap_or_else(|| t!("settings.asio_device_auto").into_owned())
            };
            h_flex()
                .gap_1p5()
                .items_center()
                .when(sp.output_mode == OutputMode::Asio, |h| {
                    h.child(
                        Button::new("sp-asio-panel")
                            .xsmall()
                            .ghost()
                            .icon(lucide("sliders-horizontal"))
                            .tooltip(t!("settings.asio_control_panel"))
                            .on_click(move |_, _, cx| {
                                state_panel.read(cx).open_asio_control_panel();
                            }),
                    )
                })
                .child(
                    Button::new("sp-asio-picker")
                        .xsmall()
                        .outline()
                        .icon(lucide("volume-2"))
                        .label(asio_btn_label)
                        .max_w(sz(178.))
                        .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                            let drivers = mono_audio::list_asio_devices();
                            let st_auto = state_dev.clone();
                            let mut menu = menu.item(
                                PopupMenuItem::new(t!("settings.asio_device_auto"))
                                    .checked(current_asio.is_none())
                                    .on_click(move |_, _, cx| {
                                        st_auto.update(cx, |s, cx| s.set_asio_device(None, cx));
                                    }),
                            );
                            menu = menu.separator();
                            if drivers.is_empty() {
                                menu = menu.item(
                                    PopupMenuItem::new(t!("settings.asio_no_drivers"))
                                        .disabled(true),
                                );
                            } else {
                                for drv in drivers {
                                    let st = state_dev.clone();
                                    let name = drv.name.clone();
                                    let checked = current_asio.as_deref() == Some(name.as_str());
                                    menu = menu.item(
                                        PopupMenuItem::new(drv.name).checked(checked).on_click(
                                            move |_, _, cx| {
                                                let name = name.clone();
                                                st.update(cx, |s, cx| {
                                                    s.set_asio_device(Some(name), cx)
                                                });
                                            },
                                        ),
                                    );
                                }
                            }
                            menu
                        }),
                )
                .into_any_element()
        } else {
            let device_btn_label = active_device
                .clone()
                .or_else(|| output_choice.clone())
                .unwrap_or_else(|| t!("settings.output_device_system").into_owned());
            let state_dev = self.state.clone();
            let current_choice = output_choice.clone();
            Button::new("sp-device-picker")
                .xsmall()
                .outline()
                .icon(lucide("volume-2"))
                .label(device_btn_label)
                .max_w(sz(178.))
                .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                    let devices = mono_audio::list_output_devices();
                    let st_sys = state_dev.clone();
                    let mut menu = menu.item(
                        PopupMenuItem::new(t!("settings.output_device_system"))
                            .checked(current_choice.is_none())
                            .on_click(move |_, _, cx| {
                                st_sys.update(cx, |s, cx| s.set_output_device(None, cx));
                            }),
                    );
                    if !devices.is_empty() {
                        menu = menu.separator();
                    }
                    for dev in devices {
                        let st = state_dev.clone();
                        let name = dev.name.clone();
                        let label = if dev.is_default {
                            t!("settings.output_device_default_tag", name = dev.name).into_owned()
                        } else {
                            dev.name
                        };
                        let checked = current_choice.as_deref() == Some(name.as_str());
                        menu = menu.item(PopupMenuItem::new(label).checked(checked).on_click(
                            move |_, _, cx| {
                                let name = name.clone();
                                st.update(cx, |s, cx| s.set_output_device(Some(name), cx));
                            },
                        ));
                    }
                    menu
                })
                .into_any_element()
        };

        let state_mode = self.state.clone();
        let state_direct = self.state.clone();
        let state_online = self.state.clone();
        let app_settings = self.app.clone();

        v_flex()
            .w_full()
            .min_w_0()
            .gap_3()
            .pt_1()
            // Top Verdict + Live Format Flow + WASAPI Exclusive Quick Switch
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .px_3p5()
                    .py_3()
                    .gap_3()
                    .items_center()
                    .justify_between()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(hero_border)
                    .bg(hero_bg)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .size(sz(9.))
                                            .flex_none()
                                            .rounded_full()
                                            .bg(verdict_dot),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_semibold()
                                            .truncate()
                                            .child(verdict_title),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .text_xs()
                                    .text_color(muted)
                                    .when(!src_flow.is_empty(), |h| {
                                        h.child(
                                            div()
                                                .font_medium()
                                                .text_color(theme.foreground.opacity(0.85))
                                                .child(src_flow.clone()),
                                        )
                                    })
                                    .when(!src_flow.is_empty() && !out_flow.is_empty(), |h| {
                                        h.child(div().text_color(muted).child("→")).child(
                                            div()
                                                .font_medium()
                                                .text_color(if sp.bit_perfect {
                                                    emerald
                                                } else if sp.resampled {
                                                    amber
                                                } else {
                                                    theme.foreground.opacity(0.85)
                                                })
                                                .truncate()
                                                .child(out_flow.clone()),
                                        )
                                    })
                                    .when(src_flow.is_empty(), |h| {
                                        h.child(t!("signal_path.idle"))
                                    }),
                            ),
                    )
                    .when(wasapi_supported || asio_supported, |h| {
                        let modes = [
                            (
                                OutputMode::Shared,
                                "shared",
                                t!("signal_path.mode_short_shared"),
                                true,
                            ),
                            (
                                OutputMode::WasapiExclusive,
                                "wasapi",
                                t!("signal_path.mode_short_wasapi"),
                                wasapi_supported,
                            ),
                            (
                                OutputMode::Asio,
                                "asio",
                                t!("signal_path.mode_short_asio"),
                                asio_supported,
                            ),
                        ];
                        h.child(
                            h_flex()
                                .flex_none()
                                .p(sz(2.))
                                .gap(sz(2.))
                                .rounded(theme.radius)
                                .bg(theme.secondary.opacity(0.75))
                                .children(modes.into_iter().map(|(mode, key, label, supported)| {
                                    let st = state_mode.clone();
                                    let selected = output_mode_req == mode;
                                    let active_c = if sp.bit_perfect { emerald } else { dsp_blue };
                                    Button::new(SharedString::from(format!("sp-mode-{key}")))
                                        .xsmall()
                                        .label(label)
                                        .disabled(!supported)
                                        .selected(selected)
                                        .when(selected && mode.is_exclusive(), |b| {
                                            b.outline()
                                                .bg(theme.background)
                                                .border_color(active_c.opacity(0.55))
                                                .text_color(active_c)
                                        })
                                        .when(selected && !mode.is_exclusive(), |b| {
                                            b.outline().bg(theme.background)
                                        })
                                        .when(!selected, |b| b.ghost().text_color(muted))
                                        .on_click(move |_, _, cx| {
                                            st.update(cx, |s, cx| s.set_output_mode(mode, cx));
                                        })
                                })),
                        )
                    }),
            )
            // Active local lossless takeover banner (inline actions)
            .when_some(takeover, |v, tk| {
                let state_sw = state_online.clone();
                let reveal = tk.file_path.clone();
                let file_name = tk
                    .file_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
                    .to_string();
                v.child(
                    h_flex()
                        .w_full()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .items_center()
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(emerald.opacity(0.35))
                        .bg(emerald.opacity(0.08))
                        .child(lucide("hard-drive").xsmall().text_color(emerald))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .truncate()
                                .child(file_name),
                        )
                        .child(
                            Button::new("sp-reveal-takeover")
                                .xsmall()
                                .ghost()
                                .icon(lucide("folder-open"))
                                .tooltip(t!("properties.reveal_in_folder"))
                                .on_click(move |_, _, _| {
                                    AppState::reveal_in_file_manager(&reveal);
                                }),
                        )
                        .child(
                            Button::new("sp-switch-online")
                                .xsmall()
                                .outline()
                                .label(t!("signal_path.use_online"))
                                .on_click(move |_, _, cx| {
                                    state_sw.update(cx, |s, cx| s.play_original_online_stream(cx));
                                }),
                        ),
                )
            })
            // Unified Interactive Signal Timeline Card (no bulky nested boxes!)
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .overflow_hidden()
                    .child(signal_row(
                        src_dot,
                        true,
                        false,
                        t!("signal_path.stage_source"),
                        src_sub,
                        None,
                        src_right,
                        cx,
                    ))
                    .child(signal_row(
                        rg_dot,
                        false,
                        false,
                        t!("signal_path.stage_rg"),
                        rg_sub,
                        None,
                        rg_control,
                        cx,
                    ))
                    .child(signal_row(
                        eq_dot,
                        false,
                        false,
                        t!("signal_path.stage_eq"),
                        eq_sub,
                        None,
                        eq_control,
                        cx,
                    ))
                    .child(signal_row(
                        engine_dot,
                        false,
                        false,
                        t!("signal_path.stage_engine"),
                        engine_sub,
                        None,
                        engine_control,
                        cx,
                    ))
                    .child(signal_row(
                        out_dot,
                        false,
                        true,
                        out_title,
                        out_sub,
                        sp.resampled.then_some(amber),
                        output_control,
                        cx,
                    )),
            )
            // Software volume attenuation note (when only volume prevents strict Bit-Perfect)
            .when(volume_attenuated, |v| {
                let pct = (volume * 100.0).round() as u32;
                v.child(
                    div()
                        .w_full()
                        .px_3()
                        .py_2()
                        .rounded(theme.radius)
                        .bg(dsp_blue.opacity(0.08))
                        .border_1()
                        .border_color(dsp_blue.opacity(0.28))
                        .text_xs()
                        .text_color(muted)
                        .child(t!("signal_path.volume_attenuated_hint", pct = pct).into_owned()),
                )
            })
            // Exclusive / ASIO fallback warning (if any)
            .when_some(sp.exclusive_fallback.clone(), |v, reason| {
                let text = if output_mode_req == OutputMode::Asio {
                    t!("signal_path.asio_fallback_reason", reason = reason).into_owned()
                } else {
                    t!("signal_path.fallback_reason", reason = reason).into_owned()
                };
                v.child(
                    div()
                        .w_full()
                        .px_3()
                        .py_2()
                        .rounded(theme.radius)
                        .bg(amber.opacity(0.10))
                        .border_1()
                        .border_color(amber.opacity(0.35))
                        .text_xs()
                        .text_color(theme.foreground)
                        .child(text),
                )
            })
            // Practical footer: One-click direct chain + full EQ/audio settings
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .pt_1()
                    .child(if (wasapi_supported || asio_supported) && !already_direct {
                        Button::new("sp-direct-chain")
                            .small()
                            .ghost()
                            .icon(lucide("sparkles"))
                            .label(t!("signal_path.direct_chain_btn"))
                            .on_click(move |_, _, cx| {
                                state_direct.update(cx, |s, cx| s.enable_direct_chain(cx));
                            })
                            .into_any_element()
                    } else {
                        div().into_any_element()
                    })
                    .child(
                        Button::new("sp-open-settings")
                            .small()
                            .outline()
                            .icon(lucide("sliders-horizontal"))
                            .label(t!("signal_path.open_audio_settings"))
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                app_settings.update(cx, |this, cx| {
                                    this.open_settings_window(cx);
                                });
                            }),
                    ),
            )
    }
}

impl MonoApp {
    /// Open the Track Properties modal for any track (local or online).
    pub(super) fn open_track_properties(
        &mut self,
        track: Track,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.clone();
        let app = cx.entity().clone();
        let s = self.state.read(cx);
        let is_current = s.current_track().is_some_and(|c| c.key == track.key);
        let takeover = if is_current {
            s.current_takeover.clone()
        } else {
            None
        };
        let local_details = if track.key.provider == ProviderId::Local {
            s.local_track_details(track.id())
        } else {
            takeover
                .as_ref()
                .and_then(|tk| s.local_track_details(&tk.local_track_id))
        };
        let current_sp = if is_current {
            Some(s.status.signal_path.clone())
        } else {
            None
        };
        let current_quality = if is_current { s.stream_quality } else { None };
        let current_stream_meta = if is_current {
            s.current_stream_telemetry().cloned()
        } else {
            None
        };

        window.open_dialog(cx, move |dialog, _, cx| {
            let theme = cx.theme();
            let muted = theme.muted_foreground;
            let pid = track.key.provider;

            let fmt_str = local_details
                .as_ref()
                .map(|d| d.format.to_ascii_uppercase())
                .or_else(|| takeover.as_ref().map(|t| t.format.to_ascii_uppercase()))
                .or_else(|| {
                    current_sp
                        .as_ref()
                        .and_then(|sp| sp.source_format.clone())
                        .map(|f| f.to_ascii_uppercase())
                })
                .or_else(|| {
                    current_stream_meta
                        .as_ref()
                        .map(|m| m.format.to_ascii_uppercase())
                });
            let quality_str = local_details
                .as_ref()
                .map(|d| d.quality.label().into_owned())
                .or_else(|| takeover.as_ref().map(|t| t.quality.label().into_owned()))
                .or_else(|| current_quality.map(|q| q.label().into_owned()));
            let sample_rate = local_details
                .as_ref()
                .and_then(|d| d.sample_rate)
                .or_else(|| takeover.as_ref().and_then(|t| t.sample_rate))
                .or_else(|| current_sp.as_ref().and_then(|sp| sp.source_sample_rate));
            let bit_depth = local_details
                .as_ref()
                .and_then(|d| d.bit_depth)
                .or_else(|| takeover.as_ref().and_then(|t| t.bit_depth))
                .or_else(|| current_sp.as_ref().and_then(|sp| sp.source_bit_depth));
            let channels = local_details
                .as_ref()
                .and_then(|d| d.channels.map(u16::from))
                .or_else(|| takeover.as_ref().and_then(|t| t.channels.map(u16::from)))
                .or_else(|| current_sp.as_ref().and_then(|sp| sp.source_channels));
            let bitrate = local_details
                .as_ref()
                .map(|d| d.bitrate)
                .or_else(|| takeover.as_ref().map(|t| t.bitrate))
                .or_else(|| current_stream_meta.as_ref().map(|m| m.bitrate))
                .unwrap_or(0);
            let file_size = local_details
                .as_ref()
                .map(|d| d.file_size)
                .or_else(|| current_stream_meta.as_ref().map(|m| m.size))
                .unwrap_or(0);
            let file_path = local_details
                .as_ref()
                .map(|d| d.path.clone())
                .or_else(|| takeover.as_ref().map(|t| t.file_path.clone()));

            let rg_track = local_details
                .as_ref()
                .and_then(|d| d.rg_track_gain_db.map(|g| (g, d.rg_track_peak)))
                .or_else(|| {
                    current_stream_meta
                        .as_ref()
                        .and_then(|m| m.gain_mb.map(|mb| (mb as f32 / 100.0, None)))
                });
            let rg_album = local_details
                .as_ref()
                .and_then(|d| d.rg_album_gain_db.map(|g| (g, d.rg_album_peak)))
                .or_else(|| {
                    current_stream_meta
                        .as_ref()
                        .and_then(|m| m.album_gain_mb.map(|mb| (mb as f32 / 100.0, None)))
                });

            let mut specs_card = v_flex()
                .w_full()
                .px_3p5()
                .py_2p5()
                .gap_0p5()
                .rounded(theme.radius)
                .bg(theme.secondary.opacity(0.45))
                .border_1()
                .border_color(theme.border)
                .child(kv_row(
                    t!("properties.duration").as_ref(),
                    format_duration(track.duration_ms),
                    cx,
                ));
            if let Some(fmt) = fmt_str {
                let val = match &quality_str {
                    Some(q) => format!("{fmt} · {q}"),
                    None => fmt,
                };
                specs_card = specs_card.child(kv_row(t!("properties.format").as_ref(), val, cx));
            } else if let Some(q) = quality_str {
                specs_card = specs_card.child(kv_row(t!("properties.quality").as_ref(), q, cx));
            }
            if let Some(sr) = sample_rate {
                let val = match bit_depth {
                    Some(bd) => format!("{} / {bd}-bit", format_sample_rate(sr)),
                    None => format_sample_rate(sr),
                };
                specs_card =
                    specs_card.child(kv_row(t!("properties.sample_rate").as_ref(), val, cx));
            }
            if let Some(ch) = channels {
                specs_card = specs_card.child(kv_row(
                    t!("properties.channels").as_ref(),
                    format_channels(ch),
                    cx,
                ));
            }
            if bitrate > 0 {
                specs_card = specs_card.child(kv_row(
                    t!("properties.bitrate").as_ref(),
                    format_bitrate(bitrate),
                    cx,
                ));
            }
            if file_size > 0 {
                specs_card = specs_card.child(kv_row(
                    t!("properties.file_size").as_ref(),
                    format_file_size(file_size),
                    cx,
                ));
            }
            if let Some((db, peak)) = rg_track {
                let s = match peak {
                    Some(p) => format!("{db:+.2} dB (peak {p:.3})"),
                    None => format!("{db:+.2} dB"),
                };
                specs_card = specs_card.child(kv_row(t!("properties.rg_track").as_ref(), s, cx));
            }
            if let Some((db, peak)) = rg_album {
                let s = match peak {
                    Some(p) => format!("{db:+.2} dB (peak {p:.3})"),
                    None => format!("{db:+.2} dB"),
                };
                specs_card = specs_card.child(kv_row(t!("properties.rg_album").as_ref(), s, cx));
            }
            if let Some(det) = &local_details
                && (det.range_start_ms.is_some() || det.range_end_ms.is_some())
            {
                let start = format_duration(det.range_start_ms.unwrap_or(0));
                let end = det
                    .range_end_ms
                    .map(format_duration)
                    .unwrap_or_else(|| "EOF".into());
                specs_card = specs_card.child(kv_row(
                    t!("properties.cue_range").as_ref(),
                    format!("{start} → {end}"),
                    cx,
                ));
            }

            let state_switch = state.clone();
            let app_signal = app.clone();

            dialog
                .title(t!("properties.title"))
                .w(sz(520.))
                .child(
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .gap_4()
                        .pt_2()
                        .child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .gap_3p5()
                                .items_center()
                                .child(cover(track.album.cover_url.as_deref(), 64., cx))
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_base()
                                                .font_bold()
                                                .truncate()
                                                .child(track.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(muted)
                                                .truncate()
                                                .child(format!(
                                                    "{} · {}",
                                                    track.artist_names(),
                                                    if track.album.name.is_empty() {
                                                        "-"
                                                    } else {
                                                        &track.album.name
                                                    }
                                                )),
                                        )
                                        .child(
                                            h_flex()
                                                .gap_1p5()
                                                .items_center()
                                                .child(
                                                    provider_icon(pid)
                                                        .size(sz(12.))
                                                        .text_color(rgb(pid.color())),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(muted)
                                                        .child(pid.name()),
                                                )
                                                .when(takeover.is_some(), |h| {
                                                    h.child(
                                                        Tag::success().xsmall().child(
                                                            t!("signal_path.takeover_badge"),
                                                        ),
                                                    )
                                                }),
                                        ),
                                ),
                        )
                        .child(
                            v_flex()
                                .gap_1p5()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(muted)
                                        .child(t!("properties.audio_specs")),
                                )
                                .child(specs_card),
                        )
                        .when_some(file_path, |v, path| {
                            let reveal_path = path.clone();
                            v.child(
                                v_flex()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(muted)
                                            .child(t!("properties.file_location")),
                                    )
                                    .child(
                                        v_flex()
                                            .w_full()
                                            .min_w_0()
                                            .px_3()
                                            .py_2p5()
                                            .gap_2()
                                            .rounded(theme.radius)
                                            .bg(theme.secondary.opacity(0.45))
                                            .border_1()
                                            .border_color(theme.border)
                                            .child(
                                                div()
                                                    .w_full()
                                                    .text_xs()
                                                    .text_color(theme.foreground)
                                                    .child(path.display().to_string()),
                                            )
                                            .child(
                                                h_flex()
                                                    .gap_2()
                                                    .justify_end()
                                                    .when(takeover.is_some(), |h| {
                                                        let state_sw = state_switch.clone();
                                                        h.child(
                                                            Button::new("props-use-online")
                                                                .xsmall()
                                                                .outline()
                                                                .label(t!("signal_path.use_online"))
                                                                .on_click(move |_, window, cx| {
                                                                    state_sw.update(cx, |s, cx| {
                                                                        s.play_original_online_stream(
                                                                            cx,
                                                                        );
                                                                    });
                                                                    window.close_dialog(cx);
                                                                }),
                                                        )
                                                    })
                                                    .child(
                                                        Button::new("props-reveal-file")
                                                            .xsmall()
                                                            .outline()
                                                            .icon(lucide("folder-open"))
                                                            .label(t!("properties.reveal_in_folder"))
                                                            .on_click(move |_, _, _| {
                                                                AppState::reveal_in_file_manager(
                                                                    &reveal_path,
                                                                );
                                                            }),
                                                    ),
                                            ),
                                    ),
                            )
                        })
                        .child(
                            h_flex()
                                .justify_end()
                                .gap_2()
                                .when(is_current, |h| {
                                    let app_sp = app_signal.clone();
                                    h.child(
                                        Button::new("props-open-signal-path")
                                            .outline()
                                            .icon(lucide("activity"))
                                            .label(t!("signal_path.title"))
                                            .on_click(move |_, window, cx| {
                                                window.close_dialog(cx);
                                                app_sp.update(cx, |this, cx| {
                                                    this.open_signal_path_dialog(window, cx);
                                                });
                                            }),
                                    )
                                })
                                .child(
                                    Button::new("props-close")
                                        .outline()
                                        .label(t!("common.close"))
                                        .on_click(|_, window, cx| window.close_dialog(cx)),
                                ),
                        ),
                )
        });
    }

    /// Open the live interactive Signal Path & Audio Output Control Center.
    pub(super) fn open_signal_path_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.clone();
        let app = cx.entity().clone();
        let view = cx.new(|cx| SignalPathView::new(state, app, window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(t!("signal_path.title"))
                .w(sz(496.))
                .child(view.clone())
        });
    }
}
