//! Standalone settings window and music-source (account + local folder) management.

use std::rc::Rc;

use super::motion::{self, SPRING_SILK};
use super::selection::{AnimatedButtonExt as _, Marker, Selection};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Selectable as _, Sizable as _, StyledExt as _, TitleBar,
    WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_audio::{DEFAULT_CACHE_LIMIT_MB, EQ_PRESETS, OutputMode};
use mono_core::{ProviderId, Quality, ReplayGainMode};
use rust_i18n::t;

use crate::hotkeys::{self, CaptureError, HotkeyAction};
use crate::i18n::Language;
use crate::state::{AppEvent, AppState};
use crate::theme::{AppearanceMode, MonoTheme};
use crate::updater::{UpdateChannel, UpdateStatus};

use super::plugins::PluginsPanel;
use super::widgets::{blend, lucide, mono_logo, sz};
use super::{CloseSettings, FocusSettingsSearch, MonoApp};

const SCALES: [(f32, &str); 5] = [
    (0.9, "90%"),
    (1.0, "100%"),
    (1.125, "112%"),
    (1.25, "125%"),
    (1.375, "137%"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SettingsPage {
    General,
    Appearance,
    Playback,
    Equalizer,
    Sources,
    Plugins,
    Desktop,
    About,
}

impl SettingsPage {
    const ALL: [Self; 8] = [
        Self::General,
        Self::Appearance,
        Self::Playback,
        Self::Equalizer,
        Self::Sources,
        Self::Plugins,
        Self::Desktop,
        Self::About,
    ];

    fn index(self) -> usize {
        Self::ALL.iter().position(|p| *p == self).unwrap_or(0)
    }

    fn key(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Appearance => "appearance",
            Self::Playback => "playback",
            Self::Equalizer => "equalizer",
            Self::Sources => "sources",
            Self::Plugins => "plugins",
            Self::Desktop => "desktop",
            Self::About => "about",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::General => "settings-2",
            Self::Appearance => "palette",
            Self::Playback => "volume-2",
            Self::Equalizer => "sliders-horizontal",
            Self::Sources => "library",
            Self::Plugins => "puzzle",
            Self::Desktop => "keyboard",
            Self::About => "info",
        }
    }

    fn title(self) -> String {
        match self {
            Self::General => t!("settings.page_general").into_owned(),
            Self::Appearance => t!("settings.page_appearance").into_owned(),
            Self::Playback => t!("settings.page_playback").into_owned(),
            Self::Equalizer => t!("settings.page_equalizer").into_owned(),
            Self::Sources => t!("settings.page_sources").into_owned(),
            Self::Plugins => t!("plugins.title").into_owned(),
            Self::Desktop => t!("settings.desktop").into_owned(),
            Self::About => t!("settings.about").into_owned(),
        }
    }

    fn hint(self) -> String {
        match self {
            Self::General => t!("settings.page_general_hint").into_owned(),
            Self::Appearance => t!("settings.page_appearance_hint").into_owned(),
            Self::Playback => t!("settings.page_playback_hint").into_owned(),
            Self::Equalizer => t!("settings.page_equalizer_hint").into_owned(),
            Self::Sources => t!("settings.sources_hint").into_owned(),
            Self::Plugins => t!("plugins.hint").into_owned(),
            Self::Desktop => t!("settings.page_desktop_hint").into_owned(),
            Self::About => t!("settings.page_about_hint").into_owned(),
        }
    }

    fn keywords(self) -> &'static str {
        match self {
            Self::General => {
                "通用 界面 侧栏 侧边栏 位置 语言 缩放 大小 自动播放 续播 \
                 general interface sidebar position language scale zoom autoplay queue"
            }
            Self::Appearance => {
                "外观 主题 浅色 深色 模式 动效 动态效果 高级视效 水晶 模糊 \
                 appearance theme light dark mode motion animation effects crystal blur"
            }
            Self::Playback => {
                "播放 输出 输出模式 设备 声卡 wasapi asio 独占 音质 无损 缓存 交叉淡入淡出 淡入淡出 \
                 无缝 replaygain 响度 均衡 本地无损 接管 \
                 playback output device shared exclusive quality lossless cache crossfade gapless \
                 replaygain loudness local take over"
            }
            Self::Equalizer => {
                "均衡器 参数均衡器 音效 eq peq 频段 曲线 预设 autoeq 前置增益 增益 旁路 \
                 equalizer equaliser audio preset frequency band preamp bypass"
            }
            Self::Sources => {
                "音源 音源与账号 平台 账号 登录 本地 文件夹 音乐库 扫描 曲库 \
                 sources accounts providers login sign in local folder library scan"
            }
            Self::Plugins => {
                "插件 扩展 音源 平台 添加 安装 更新 删除 wasm \
                 plugins extensions add-ons sources providers install update remove"
            }
            Self::Desktop => {
                "桌面 窗口 托盘 关闭 最小化 退出 快捷键 全局快捷键 热键 文件关联 打开方式 默认播放器 \
                 desktop window tray close minimize quit shortcut shortcuts hotkey hotkeys keyboard \
                 file association open with default player"
            }
            Self::About => {
                "关于 更新 版本 通道 稳定版 夜间 自动更新 自动检查 启动 开机 数据 日志 \
                 about update version channel stable nightly auto startup launch data logs"
            }
        }
    }

    fn resettable(self) -> bool {
        !matches!(self, Self::Sources | Self::Plugins)
    }

    fn matches(self, query: &str) -> bool {
        let haystack =
            format!("{} {} {}", self.title(), self.hint(), self.keywords()).to_lowercase();
        query
            .split_whitespace()
            .all(|term| haystack.contains(&term.to_lowercase()))
    }
}

fn matching_pages(query: &str) -> Vec<SettingsPage> {
    let query = query.trim();
    if query.is_empty() {
        return Vec::new();
    }
    SettingsPage::ALL
        .into_iter()
        .filter(|page| page.matches(query))
        .collect()
}

fn settings_card(cx: &App) -> Div {
    v_flex()
        .w_full()
        .min_w_0()
        .rounded(cx.theme().radius_lg)
        .border_1()
        .border_color(cx.theme().border.opacity(0.85))
        .bg(cx.theme().secondary.opacity(0.42))
        .overflow_hidden()
}

fn settings_section(title: &str, hint: Option<&str>, cx: &App) -> Div {
    v_flex()
        .w_full()
        .min_w_0()
        .gap_1()
        .child(div().font_semibold().text_lg().child(title.to_string()))
        .when_some(hint, |d, h| {
            d.child(
                div()
                    .w_full()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(h.to_string()),
            )
        })
}

pub(super) fn section_group(
    title: &str,
    hint: Option<&str>,
    content: impl IntoElement,
    cx: &App,
) -> Div {
    v_flex()
        .w_full()
        .min_w_0()
        .gap_3()
        .child(settings_section(title, hint, cx))
        .child(content)
}

fn settings_row(label: &str, hint: &str, control: AnyElement, cx: &App) -> Div {
    let muted = cx.theme().muted_foreground;
    h_flex()
        .w_full()
        .min_w_0()
        .px_5()
        .py_4()
        .gap_x_6()
        .gap_y_3()
        .flex_wrap()
        .justify_between()
        .items_center()
        .child(
            v_flex()
                .flex_1()
                .min_w(sz(220.))
                .gap_1()
                .child(div().font_semibold().child(label.to_string()))
                .when(!hint.is_empty(), |d| {
                    d.child(
                        div()
                            .w_full()
                            .text_sm()
                            .line_height(relative(1.35))
                            .text_color(muted)
                            .child(hint.to_string()),
                    )
                }),
        )
        .child(div().flex_none().max_w_full().child(control))
}

/// `.mp3 .flac .wav …`
pub(super) fn format_list(exts: &[&str]) -> String {
    const SHOWN: usize = 8;
    let mut list: Vec<_> = exts
        .iter()
        .take(SHOWN)
        .map(|ext| format!(".{ext}"))
        .collect();
    if exts.len() > SHOWN {
        list.push("…".into());
    }
    list.join(" ")
}

pub(super) fn rows_card(rows: Vec<AnyElement>, cx: &App) -> Div {
    let count = rows.len();
    settings_card(cx).children(rows.into_iter().enumerate().map(|(index, row)| {
        div()
            .w_full()
            .min_w_0()
            .when(index + 1 < count, |d| {
                d.border_b_1().border_color(cx.theme().border.opacity(0.65))
            })
            .child(row)
    }))
}

fn segmented(cx: &App) -> Div {
    h_flex()
        .flex_wrap()
        .gap(sz(2.))
        .p(sz(3.))
        .rounded(cx.theme().radius_lg)
        .bg(cx.theme().secondary.opacity(0.72))
        .border_1()
        .border_color(cx.theme().border.opacity(0.55))
}

#[derive(IntoElement)]
struct ChoiceButton {
    button: Button,
    id: ElementId,
    selected: bool,
    primary: Hsla,
    foreground: Hsla,
    muted: Hsla,
}

impl ChoiceButton {
    fn disabled(mut self, disabled: bool) -> Self {
        self.button = self.button.disabled(disabled);
        self
    }

    fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.button = self.button.on_click(handler);
        self
    }
}

impl RenderOnce for ChoiceButton {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.button.with_spring(
            self.id,
            SpringAnimation::new(SPRING_SILK)
                .to(f32::from(self.selected))
                .with_epsilon(0.004),
            move |button, t| {
                let t = t.clamp(0., 1.);
                button
                    .bg(self.primary.opacity(0.2 * t))
                    .border_color(self.primary.opacity(0.6 * t))
                    .text_color(blend(self.muted, self.foreground, t))
                    .when(t >= 0.5, |button| button.font_medium())
            },
        )
    }
}

fn choice_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    cx: &App,
) -> ChoiceButton {
    let id = id.into();
    let theme = cx.theme();
    ChoiceButton {
        button: Button::new(id.clone())
            .label(label)
            .outline()
            .selected(selected),
        id,
        selected,
        primary: theme.primary,
        foreground: theme.foreground,
        muted: theme.muted_foreground,
    }
}

fn settings_switch(
    id: &'static str,
    checked: bool,
    label: impl Into<SharedString>,
    on_toggle: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> Switch {
    Switch::new(id)
        .large()
        .checked(checked)
        .accessibility_label(label)
        .on_click(on_toggle)
}

fn reset_page_defaults(state: &Entity<AppState>, page: SettingsPage, cx: &mut App) {
    state.update(cx, |s, cx| match page {
        SettingsPage::General => {
            s.position_sidebar(false, cx);
            s.set_language(Language::Auto, cx);
            s.set_ui_scale(1.0, cx);
            s.set_autoplay(true, cx);
        }
        SettingsPage::Appearance => {
            s.update_theme_field(true, |theme| *theme = MonoTheme::default(), cx);
        }
        SettingsPage::Playback => {
            s.set_output_mode(OutputMode::Shared, cx);
            s.set_output_device(None, cx);
            s.set_asio_device(None, cx);
            s.set_crossfade_ms(0, cx);
            s.set_replay_gain_mode(ReplayGainMode::Track, cx);
            s.set_prefer_local_lossless(true, cx);
            s.set_quality(Quality::Higher, cx);
            s.set_audio_cache_mb(DEFAULT_CACHE_LIMIT_MB, cx);
        }
        SettingsPage::Equalizer => {
            s.reset_eq(cx);
            s.set_auto_switch_device_eq(true, cx);
        }
        SettingsPage::Desktop => {
            s.set_close_to_tray(true, cx);
            s.set_default_player(true, cx);
            s.set_global_hotkeys(true, cx);
            s.reset_hotkey_bindings(cx);
        }
        SettingsPage::About => {
            s.set_update_channel(UpdateChannel::default(), cx);
            s.set_auto_check_updates(true, cx);
            s.set_auto_start(true, cx);
            s.set_auto_update(true, cx);
        }
        SettingsPage::Sources | SettingsPage::Plugins => {}
    });
}

fn badge(id: ProviderId) -> impl IntoElement {
    let icon = super::widgets::provider_icon(id);
    div()
        .size(sz(44.))
        .flex_none()
        .rounded(sz(12.))
        .bg(rgb(id.color()))
        .flex()
        .items_center()
        .justify_center()
        .text_color(white())
        .child(icon.size(sz(24.)))
}

fn open_autoeq_import_dialog(state: Entity<AppState>, window: &mut Window, cx: &mut App) {
    let input = cx.new(|cx| {
        TextareaState::new(window, cx)
            .rows(8)
            .placeholder(t!("settings.eq_autoeq_placeholder"))
    });
    input.update(cx, |st, cx| st.focus(window, cx));
    let input_ok = input.clone();
    window.open_dialog(cx, move |dialog, _, cx| {
        let state = state.clone();
        let input_ok = input_ok.clone();
        let muted = cx.theme().muted_foreground;
        dialog
            .title(t!("settings.eq_autoeq_title"))
            .w(sz(520.))
            .child(
                v_flex()
                    .gap_3()
                    .pt_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(t!("settings.eq_autoeq_hint")),
                    )
                    .child(div().h(sz(210.)).child(Textarea::new(&input).h_full()))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("autoeq-cancel")
                                    .label(t!("common.cancel"))
                                    .outline()
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(
                                Button::new("autoeq-import-ok")
                                    .label(t!("settings.eq_autoeq_apply"))
                                    .primary()
                                    .on_click(move |_, window, cx| {
                                        let text = input_ok.read(cx).value().to_string();
                                        let res =
                                            state.update(cx, |s, cx| s.import_autoeq(&text, cx));
                                        match res {
                                            Ok(()) => window.close_dialog(cx),
                                            Err(err) => {
                                                window.push_notification(
                                                    Notification::error(
                                                        t!(
                                                            "settings.eq_autoeq_failed",
                                                            error = err
                                                        )
                                                        .into_owned(),
                                                    ),
                                                    cx,
                                                );
                                            }
                                        }
                                    }),
                            ),
                    ),
            )
    });
}

fn format_eq_freq(hz: f32) -> String {
    if hz >= 1000.0 {
        let khz = hz / 1000.0;
        if (khz - khz.round()).abs() < 0.05 {
            format!("{}k", khz.round() as u32)
        } else {
            format!("{khz:.1}k")
        }
    } else {
        format!("{}", hz.round() as u32)
    }
}

fn pick_local_folders_for(state: Entity<AppState>, cx: &mut App) {
    let rx = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: true,
        prompt: Some(t!("settings.pick_folder_prompt").into()),
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = rx.await {
            state.update(cx, |s, cx| s.add_local_folders(paths, cx));
        }
    })
    .detach();
}

impl MonoApp {
    /// Open the native OS directory picker to add local music folders.
    pub(super) fn pick_local_folders(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        pick_local_folders_for(self.state.clone(), cx);
    }

    pub(super) fn open_create_playlist(
        &mut self,
        provider: ProviderId,
        initial_track: Option<mono_core::Track>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.clone();
        let title = if provider == ProviderId::LOCAL {
            t!("settings.new_local_playlist").into_owned()
        } else {
            t!("settings.new_provider_playlist", provider = provider.name()).into_owned()
        };
        let placeholder = if initial_track.is_some() {
            t!("settings.playlist_name_placeholder_add")
        } else {
            t!("settings.playlist_name_placeholder")
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        input.update(cx, |st, cx| st.focus(window, cx));
        let sub_state = state.clone();
        let sub_track = initial_track.clone();
        let enter_sub = cx.subscribe_in(
            &input,
            window,
            move |_, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let name = input.read(cx).value().to_string();
                    let track = sub_track.clone();
                    let ok =
                        sub_state.update(cx, |s, cx| s.create_playlist(provider, name, track, cx));
                    if ok {
                        window.close_dialog(cx);
                    }
                }
            },
        );
        enter_sub.detach();
        let input_ok = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let state = state.clone();
            let input_ok = input_ok.clone();
            let track = initial_track.clone();
            dialog.title(title.clone()).w(sz(400.)).child(
                v_flex().gap_4().pt_2().child(Input::new(&input)).child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("create-pl-cancel")
                                .label(t!("common.cancel"))
                                .outline()
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("create-pl-ok")
                                .label(if track.is_some() {
                                    t!("common.create_and_add")
                                } else {
                                    t!("common.create")
                                })
                                .primary()
                                .on_click(move |_, window, cx| {
                                    let name = input_ok.read(cx).value().to_string();
                                    let track = track.clone();
                                    let ok = state.update(cx, |s, cx| {
                                        s.create_playlist(provider, name, track, cx)
                                    });
                                    if ok {
                                        window.close_dialog(cx);
                                    }
                                }),
                        ),
                ),
            )
        });
    }

    pub(super) fn open_rename_local_playlist(
        &mut self,
        id: String,
        current_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.clone();
        let input = cx.new(|cx| {
            let mut st =
                InputState::new(window, cx).placeholder(t!("settings.new_name_placeholder"));
            st.set_value(current_name, window, cx);
            st
        });
        let input_ok = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let state = state.clone();
            let input_ok = input_ok.clone();
            let id = id.clone();
            dialog
                .title(t!("settings.rename_local_playlist"))
                .w(sz(380.))
                .child(
                    v_flex().gap_4().pt_2().child(Input::new(&input)).child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("rename-pl-cancel")
                                    .label(t!("common.cancel"))
                                    .outline()
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(
                                Button::new("rename-pl-ok")
                                    .label(t!("common.save"))
                                    .primary()
                                    .on_click(move |_, window, cx| {
                                        let name = input_ok.read(cx).value().to_string();
                                        let id = id.clone();
                                        let ok = state.update(cx, |s, cx| {
                                            s.rename_local_playlist(id, name, cx).is_ok()
                                        });
                                        if ok {
                                            window.close_dialog(cx);
                                        }
                                    }),
                            ),
                    ),
                )
        });
    }

    pub(super) fn open_create_hybrid_playlist(
        &mut self,
        initial_track: Option<mono_core::Track>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.clone();
        let placeholder = if initial_track.is_some() {
            t!("settings.playlist_name_placeholder_add")
        } else {
            t!("settings.playlist_name_placeholder")
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        input.update(cx, |st, cx| st.focus(window, cx));
        let sub_state = state.clone();
        let sub_track = initial_track.clone();
        let enter_sub = cx.subscribe_in(
            &input,
            window,
            move |_, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let name = input.read(cx).value().to_string();
                    let track = sub_track.clone();
                    let ok =
                        sub_state.update(cx, |s, cx| s.create_hybrid_playlist(name, track, cx));
                    if ok {
                        window.close_dialog(cx);
                    }
                }
            },
        );
        enter_sub.detach();
        let input_ok = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let state = state.clone();
            let input_ok = input_ok.clone();
            let track = initial_track.clone();
            dialog
                .title(t!("settings.new_hybrid_playlist"))
                .w(sz(400.))
                .child(
                    v_flex().gap_4().pt_2().child(Input::new(&input)).child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("create-hybrid-cancel")
                                    .label(t!("common.cancel"))
                                    .outline()
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(
                                Button::new("create-hybrid-ok")
                                    .label(if track.is_some() {
                                        t!("common.create_and_add")
                                    } else {
                                        t!("common.create")
                                    })
                                    .primary()
                                    .on_click(move |_, window, cx| {
                                        let name = input_ok.read(cx).value().to_string();
                                        let track = track.clone();
                                        let ok = state.update(cx, |s, cx| {
                                            s.create_hybrid_playlist(name, track, cx)
                                        });
                                        if ok {
                                            window.close_dialog(cx);
                                        }
                                    }),
                            ),
                    ),
                )
        });
    }

    pub(super) fn open_rename_hybrid_playlist(
        &mut self,
        id: String,
        current_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.clone();
        let input = cx.new(|cx| {
            let mut st =
                InputState::new(window, cx).placeholder(t!("settings.new_name_placeholder"));
            st.set_value(current_name, window, cx);
            st
        });
        let input_ok = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let state = state.clone();
            let input_ok = input_ok.clone();
            let id = id.clone();
            dialog
                .title(t!("settings.rename_hybrid_playlist"))
                .w(sz(380.))
                .child(
                    v_flex().gap_4().pt_2().child(Input::new(&input)).child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("rename-hybrid-cancel")
                                    .label(t!("common.cancel"))
                                    .outline()
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            )
                            .child(
                                Button::new("rename-hybrid-ok")
                                    .label(t!("common.save"))
                                    .primary()
                                    .on_click(move |_, window, cx| {
                                        let name = input_ok.read(cx).value().to_string();
                                        let id = id.clone();
                                        if !name.trim().is_empty() {
                                            state.update(cx, |s, cx| {
                                                s.rename_hybrid_playlist(id, name, cx)
                                            });
                                            window.close_dialog(cx);
                                        }
                                    }),
                            ),
                    ),
                )
        });
    }
}

/// Recording state of the global-hotkey rows.
#[derive(Default)]
struct HotkeyRecorder {
    action: Option<HotkeyAction>,
    /// Modifiers held so far, previewed in the row.
    held: Modifiers,
    /// Why the last attempt was rejected.
    error: Option<String>,
}

/// Standalone settings window sharing `AppState` and `LruImageCache` with the main window.
pub(super) struct SettingsWindow {
    state: Entity<AppState>,
    image_cache: Entity<crate::image_cache::LruImageCache>,
    open_accounts: Rc<dyn Fn(&mut App)>,
    focus: FocusHandle,
    page: SettingsPage,
    page_seq: usize,
    page_dir: i8,
    last_searching: bool,
    hovered_nav: Option<SettingsPage>,
    search: Entity<InputState>,
    plugins: Entity<PluginsPanel>,
    smooth_scroll: crate::smooth_scroll::SmoothScroll,
    recorder: HotkeyRecorder,
    _touch: Option<crate::touch::WindowsTouch>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsWindow {
    pub(super) fn new(
        state: Entity<AppState>,
        image_cache: Entity<crate::image_cache::LruImageCache>,
        open_accounts: Rc<dyn Fn(&mut App)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        window.set_window_title(&format!("{} - Mono", t!("settings.title")));
        // Close via GPUI's `remove_window()` instead of letting Win32 `DefWindowProcW`
        // destroy `HWND` before `WindowsWindow::drop` cleans up drag-drop & placement.
        window.on_window_should_close(cx, |window, _| {
            window.remove_window();
            false
        });
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("settings.search_placeholder")));

        let subscriptions = vec![
            cx.observe_in(&state, window, |_, _, _, cx| cx.notify()),
            cx.subscribe_in(
                &state,
                window,
                |this: &mut Self, _, event: &AppEvent, window, cx| match event {
                    AppEvent::Notify(msg) if window.is_window_active() => {
                        window.push_notification(Notification::new().message(msg.clone()), cx);
                    }
                    AppEvent::Error(msg) if window.is_window_active() => {
                        window.push_notification(Notification::error(msg.clone()), cx);
                    }
                    AppEvent::LanguageChanged => {
                        window.set_window_title(&format!("{} - Mono", t!("settings.title")));
                        this.search.update(cx, |input, cx| {
                            input.set_placeholder(t!("settings.search_placeholder"), window, cx)
                        });
                        cx.notify();
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &search,
                window,
                |this: &mut Self, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        let searching = !this.search.read(cx).value().trim().is_empty();
                        if searching != this.last_searching {
                            this.last_searching = searching;
                            this.page_dir = 0;
                            this.page_seq = this.page_seq.wrapping_add(1);
                        }
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        let query = this.search.read(cx).value().to_string();
                        if let Some(page) = matching_pages(&query).into_iter().next() {
                            this.go_to_page(page, Some(window), cx);
                        }
                    }
                    _ => {}
                },
            ),
            // Runs before key bindings, so a recorded Ctrl+W doesn't close the window.
            {
                let this = cx.weak_entity();
                let handle = window.window_handle();
                cx.intercept_keystrokes(move |event, window, cx| {
                    if window.window_handle() == handle
                        && this
                            .update(cx, |this, cx| this.capture_hotkey(&event.keystroke, cx))
                            .unwrap_or(false)
                    {
                        cx.stop_propagation();
                    }
                })
            },
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.stop_recording(cx);
                } else {
                    // Back from the Windows settings, perhaps.
                    this.state.update(cx, |s, cx| s.refresh_default_player(cx));
                }
            }),
            cx.on_release(|this, cx| {
                this.state.update(cx, |s, cx| {
                    s.hotkeys_suspended = false;
                    cx.notify();
                });
            }),
        ];

        let plugins = cx.new(|cx| PluginsPanel::new(state.clone(), cx));
        Self {
            state,
            image_cache,
            open_accounts,
            focus,
            page: SettingsPage::General,
            page_seq: 0,
            page_dir: 0,
            last_searching: false,
            hovered_nav: None,
            search,
            plugins,
            smooth_scroll: Default::default(),
            recorder: HotkeyRecorder::default(),
            _touch: crate::touch::WindowsTouch::install(window, cx),
            _subscriptions: subscriptions,
        }
    }

    pub(super) fn go_to_page(
        &mut self,
        page: SettingsPage,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.stop_recording(cx);
        let was_searching = !self.search.read(cx).value().trim().is_empty();
        if page != self.page {
            self.page_dir = if page.index() > self.page.index() {
                1
            } else {
                -1
            };
            self.page_seq = self.page_seq.wrapping_add(1);
            self.page = page;
        } else if was_searching {
            self.page_dir = 0;
            self.page_seq = self.page_seq.wrapping_add(1);
        }
        if was_searching && let Some(window) = window {
            self.last_searching = false;
            self.search
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    }

    fn set_hotkeys_suspended(&self, suspended: bool, cx: &mut Context<Self>) {
        if self.state.read(cx).hotkeys_suspended != suspended {
            self.state.update(cx, |s, cx| {
                s.hotkeys_suspended = suspended;
                cx.notify();
            });
        }
    }

    fn start_recording(
        &mut self,
        action: HotkeyAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        self.recorder = HotkeyRecorder {
            action: Some(action),
            ..Default::default()
        };
        self.set_hotkeys_suspended(true, cx);
        cx.notify();
    }

    fn stop_recording(&mut self, cx: &mut Context<Self>) {
        if self.recorder.action.is_some() {
            self.recorder = HotkeyRecorder::default();
            cx.notify();
        }
        self.set_hotkeys_suspended(false, cx);
    }

    /// Hotkeys come back once the recorded combination is released, so holding
    /// it a moment longer doesn't trigger it.
    fn resume_hotkeys_after_capture(&mut self, cx: &mut Context<Self>) {
        if self.recorder.action.is_none() {
            self.set_hotkeys_suspended(false, cx);
        }
    }

    /// Handles a key press while recording; returns whether it was consumed.
    fn capture_hotkey(&mut self, keystroke: &Keystroke, cx: &mut Context<Self>) -> bool {
        if !self.state.read(cx).hotkeys_suspended || keystroke.is_modifier_key() {
            return false;
        }
        let Some(action) = self.recorder.action else {
            // Auto-repeat of the combination that was just recorded.
            return true;
        };
        let plain = !keystroke.modifiers.modified();
        let hotkey = match keystroke.key.as_str() {
            "escape" if plain => {
                self.recorder = HotkeyRecorder::default();
                cx.notify();
                return true;
            }
            "backspace" | "delete" if plain => None,
            _ => match hotkeys::from_keystroke(keystroke) {
                Ok(hotkey) => Some(hotkey),
                Err(e) => {
                    self.recorder.error = Some(
                        match e {
                            CaptureError::NeedsModifier => t!("hotkeys.needs_modifier"),
                            CaptureError::Unsupported => t!("hotkeys.unsupported"),
                        }
                        .into_owned(),
                    );
                    cx.notify();
                    return true;
                }
            },
        };
        match self.bind_hotkey(action, hotkey, cx) {
            Ok(()) => self.recorder = HotkeyRecorder::default(),
            Err(error) => self.recorder.error = Some(error),
        }
        cx.notify();
        true
    }

    /// Saves a hotkey unless another action already uses it.
    fn bind_hotkey(
        &self,
        action: HotkeyAction,
        hotkey: Option<global_hotkey::hotkey::HotKey>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let bindings = &self.state.read(cx).settings.hotkey_bindings;
        if let Some(hotkey) = hotkey
            && let Some(other) = hotkeys::conflict(action, hotkey, bindings)
        {
            return Err(t!(
                "hotkeys.conflict",
                keys = hotkeys::display(hotkey),
                action = other.label()
            )
            .into_owned());
        }
        self.state.update(cx, |s, cx| {
            s.set_hotkey_binding(action.key(), action.override_for(hotkey), cx)
        });
        Ok(())
    }

    fn render_hotkey_row(&self, action: HotkeyAction, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, danger, primary) = (theme.muted_foreground, theme.danger, theme.primary);
        let s = self.state.read(cx);
        let hotkey = action.hotkey(&s.settings.hotkey_bindings);
        let customized = s.settings.hotkey_bindings.contains_key(action.key());
        let recording = self.recorder.action == Some(action);

        let (hint, hint_color) = if recording {
            match &self.recorder.error {
                Some(error) => (error.clone(), danger),
                None => (t!("hotkeys.recording_hint").into_owned(), muted),
            }
        } else if s.hotkeys_failed.contains(&action) {
            (t!("hotkeys.register_failed").into_owned(), danger)
        } else {
            (String::new(), muted)
        };
        let keys = if recording {
            hotkeys::display_partial(&self.recorder.held)
                .unwrap_or_else(|| t!("hotkeys.recording").into_owned())
        } else {
            hotkey.map_or_else(|| t!("hotkeys.unset").into_owned(), hotkeys::display)
        };
        let id = |part: &str| SharedString::from(format!("hotkey-{part}-{}", action.key()));

        h_flex()
            .w_full()
            .min_w_0()
            // Tall enough for the hint line, so rows never jump while recording.
            .min_h(sz(62.))
            .px_5()
            .py_2()
            .gap_3()
            .items_center()
            .border_t_1()
            .border_color(theme.border.opacity(0.65))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().child(action.label()))
                    .when(!hint.is_empty(), |d| {
                        d.child(div().text_xs().text_color(hint_color).child(hint))
                    }),
            )
            .when(customized && !recording, |row| {
                row.child(
                    Button::new(id("restore"))
                        .ghost()
                        .small()
                        .icon(lucide("rotate-ccw"))
                        .tooltip(t!("hotkeys.restore"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Err(error) =
                                this.bind_hotkey(action, Some(action.default_hotkey()), cx)
                            {
                                window.push_notification(Notification::error(error), cx);
                            }
                        })),
                )
            })
            .when(hotkey.is_some() && !recording, |row| {
                row.child(
                    Button::new(id("clear"))
                        .ghost()
                        .small()
                        .icon(lucide("x"))
                        .tooltip(t!("hotkeys.clear"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let _ = this.bind_hotkey(action, None, cx);
                        })),
                )
            })
            .child(
                Button::new(id("record"))
                    .outline()
                    .min_w(sz(170.))
                    .label(keys)
                    .when(recording, |b| b.border_color(primary).text_color(primary))
                    .when(hotkey.is_none() && !recording, |b| b.text_color(muted))
                    .tooltip(t!("hotkeys.change"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_recording(action, window, cx)
                    })),
            )
            .into_any_element()
    }

    fn confirm_reset_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.clone();
        let page = self.page;
        let page_title = page.title();
        let muted = cx.theme().muted_foreground;
        window.open_dialog(cx, move |dialog, _, _| {
            let state = state.clone();
            let page_title = page_title.clone();
            dialog
                .title(t!("settings.reset_confirm_title"))
                .w(sz(420.))
                .child(
                    v_flex()
                        .gap_5()
                        .pt_2()
                        .child(
                            div()
                                .text_sm()
                                .line_height(relative(1.45))
                                .text_color(muted)
                                .child(t!(
                                    "settings.reset_confirm_desc",
                                    page = page_title.clone()
                                )),
                        )
                        .child(
                            h_flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("reset-page-cancel")
                                        .label(t!("common.cancel"))
                                        .outline()
                                        .on_click(|_, window, cx| window.close_dialog(cx)),
                                )
                                .child(
                                    Button::new("reset-page-confirm")
                                        .label(t!("settings.reset_confirm_ok"))
                                        .primary()
                                        .on_click(move |_, window, cx| {
                                            reset_page_defaults(&state, page, cx);
                                            window.close_dialog(cx);
                                            let page_title = page.title();
                                            window.push_notification(
                                                Notification::new().message(t!(
                                                    "settings.reset_done",
                                                    page = page_title
                                                )),
                                                cx,
                                            );
                                        }),
                                ),
                        ),
                )
        });
    }

    fn render_page_header(&self, page: SettingsPage, cx: &App) -> AnyElement {
        let theme = cx.theme();
        h_flex()
            .w_full()
            .min_w_0()
            .gap_3()
            .items_start()
            .child(
                div()
                    .size(sz(40.))
                    .flex_none()
                    .rounded(theme.radius_lg)
                    .bg(theme.primary.opacity(0.14))
                    .text_color(theme.primary)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(lucide(page.icon()).size(sz(20.))),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .font_bold()
                            .text_size(sz(24.))
                            .line_height(relative(1.15))
                            .child(page.title()),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_sm()
                            .line_height(relative(1.45))
                            .text_color(theme.muted_foreground)
                            .child(page.hint()),
                    ),
            )
            .into_any_element()
    }

    fn render_nav_item(
        &self,
        page: SettingsPage,
        active: bool,
        selection: &Selection,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let foreground = theme.foreground;
        let primary = theme.primary;
        let secondary = theme.secondary;
        let hovered = self.hovered_nav == Some(page);
        let label_base = if hovered {
            blend(muted, foreground, 0.85)
        } else {
            muted
        };
        let key = page.key();
        h_flex()
            .id(SharedString::from(format!("settings-nav-{key}")))
            .relative()
            .role(Role::Button)
            .aria_label(page.title())
            .aria_selected(active)
            .w_full()
            .h(sz(38.))
            .flex_none()
            .px_3()
            .gap_2p5()
            .items_center()
            .rounded(theme.radius_lg)
            .cursor_pointer()
            .text_sm()
            .active(|style| style.opacity(0.82))
            .when(active, |item| item.child(selection.target()))
            .on_hover(cx.listener(move |this, is_hovered: &bool, _, cx| {
                if *is_hovered {
                    if this.hovered_nav != Some(page) {
                        this.hovered_nav = Some(page);
                        cx.notify();
                    }
                } else if this.hovered_nav == Some(page) {
                    this.hovered_nav = None;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(lucide(page.icon()).size(sz(18.)))
                    .with_spring(
                        SharedString::from(format!("settings-nav-icon-{key}")),
                        SpringAnimation::new(SPRING_SILK)
                            .to(f32::from(active))
                            .with_epsilon(0.004),
                        move |icon, t| {
                            let t = t.clamp(0., 1.);
                            let rest = if hovered {
                                blend(muted, foreground, 0.65)
                            } else {
                                muted
                            };
                            icon.text_color(blend(rest, primary, t))
                        },
                    ),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(page.title())
                    .with_spring(
                        SharedString::from(format!("settings-nav-label-{key}")),
                        SpringAnimation::new(SPRING_SILK)
                            .to(f32::from(active))
                            .with_epsilon(0.004),
                        move |label, t| {
                            let t = t.clamp(0., 1.);
                            label
                                .text_color(blend(label_base, foreground, t))
                                .when(t >= 0.5, |label| label.font_medium())
                        },
                    ),
            )
            .on_click(
                cx.listener(move |this, _, window, cx| this.go_to_page(page, Some(window), cx)),
            )
            .with_spring(
                SharedString::from(format!("settings-nav-hover-{key}")),
                SpringAnimation::new(SPRING_SILK)
                    .to(f32::from(hovered && !active))
                    .with_epsilon(0.004),
                move |item, h| {
                    let h = h.clamp(0., 1.);
                    item.bg(secondary.opacity(0.65 * h))
                },
            )
            .into_any_element()
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let query = self.search.read(cx).value().trim().to_string();
        let searching = !query.is_empty();
        let results = matching_pages(&query);
        let empty = results.is_empty();

        let selection = Selection::default();
        let nav_item = |this: &Self, page: SettingsPage, cx: &mut Context<Self>| {
            let active = if searching {
                results.first() == Some(&page)
            } else {
                this.page == page && !searching
            };
            this.render_nav_item(page, active, &selection, cx)
        };

        let group_label = |label: String| -> AnyElement {
            div()
                .w_full()
                .px_3()
                .pt_4()
                .pb_1p5()
                .text_size(sz(11.))
                .font_medium()
                .text_color(muted.opacity(0.8))
                .child(label)
                .into_any_element()
        };

        let search_box = div()
            .w_full()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border.opacity(0.8))
            .bg(theme.secondary.opacity(0.56))
            .child(
                h_flex()
                    .w_full()
                    .gap_1()
                    .items_center()
                    .px_2()
                    .py_1()
                    .child(
                        Input::new(&self.search)
                            .appearance(false)
                            .cleanable(true)
                            .aria_label(t!("settings.search_placeholder"))
                            .prefix(lucide("search").size(sz(15.)).text_color(muted))
                            .text_sm(),
                    )
                    .when(query.is_empty(), |row| {
                        row.child(
                            div()
                                .flex_none()
                                .mr_1()
                                .px_1p5()
                                .py_0p5()
                                .rounded(sz(5.))
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.background.opacity(0.55))
                                .text_size(sz(10.))
                                .text_color(muted)
                                .child(t!("settings.search_shortcut")),
                        )
                    }),
            );

        let mut nav = v_flex()
            .relative()
            .w_full()
            .gap_1()
            .child(selection.indicator(
                "settings-nav-indicator",
                Marker::Rounded(theme.radius_lg),
                theme.primary.opacity(0.16),
            ))
            .child(nav_item(self, SettingsPage::General, cx));
        nav = nav
            .child(nav_item(self, SettingsPage::Appearance, cx))
            .child(nav_item(self, SettingsPage::Playback, cx))
            .child(nav_item(self, SettingsPage::Equalizer, cx))
            .child(group_label(t!("settings.nav_group_content").into_owned()))
            .child(nav_item(self, SettingsPage::Sources, cx))
            .child(nav_item(self, SettingsPage::Plugins, cx))
            .child(nav_item(self, SettingsPage::Desktop, cx))
            .child(group_label(t!("settings.nav_group_other").into_owned()))
            .child(nav_item(self, SettingsPage::About, cx));

        let search_state = if searching {
            Some(
                div()
                    .w_full()
                    .mt_1()
                    .px_3()
                    .py_2p5()
                    .rounded(theme.radius_lg)
                    .bg(if empty {
                        theme.secondary.opacity(0.5)
                    } else {
                        theme.primary.opacity(0.1)
                    })
                    .text_xs()
                    .text_color(if empty { muted } else { theme.primary })
                    .child(if empty {
                        t!("settings.search_empty_title").into_owned()
                    } else {
                        t!("settings.search_count", count = results.len()).into_owned()
                    })
                    .with_animation(
                        ("settings-search-state", usize::from(empty)),
                        Animation::new(motion::motion_duration(motion::duration::PAGE))
                            .with_easing(motion::out_quart),
                        |el, t| {
                            if motion::reduced_motion() {
                                return el;
                            }
                            el.opacity(t)
                        },
                    ),
            )
        } else {
            None
        };

        v_flex()
            .w(sz(236.))
            .h_full()
            .flex_none()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                v_flex()
                    .w_full()
                    .px_3()
                    .pt_3()
                    .pb_4()
                    .gap_2()
                    .child(search_box)
                    .when_some(search_state, |column, state| column.child(state)),
            )
            .child(
                div()
                    .id("settings-nav-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .px_3()
                    .pt_2()
                    .pb_4()
                    .child(nav),
            )
            .child(
                h_flex()
                    .w_full()
                    .flex_none()
                    .gap_2()
                    .items_center()
                    .px_4()
                    .py_3()
                    .border_t_1()
                    .border_color(theme.sidebar_border)
                    .child(mono_logo(24.))
                    .child(
                        div()
                            .text_sm()
                            .font_semibold()
                            .text_color(theme.sidebar_foreground)
                            .child("Mono"),
                    ),
            )
            .into_any_element()
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let searching = !self.search.read(cx).value().trim().is_empty();
        let title = if searching {
            t!("settings.search_results").into_owned()
        } else {
            self.page.title()
        };
        let page_seq = self.page_seq;
        let page_dir = self.page_dir;
        let breadcrumb = div().occlude().child(
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    div()
                        .text_sm()
                        .text_color(muted)
                        .child(t!("settings.nav_root")),
                )
                .child(
                    lucide("chevron-right")
                        .size(sz(14.))
                        .text_color(muted.opacity(0.7)),
                )
                .child(
                    div()
                        .relative()
                        .text_sm()
                        .font_medium()
                        .child(title)
                        .with_animation(
                            ("settings-breadcrumb-title", page_seq),
                            Animation::new(motion::motion_duration(motion::duration::PAGE))
                                .with_easing(motion::out_quart),
                            move |el, t| {
                                if page_seq == 0 || motion::reduced_motion() {
                                    return el;
                                }
                                let rem = 1.0 - t;
                                let offset_y = match page_dir {
                                    1 => 6.0 * rem,
                                    -1 => -6.0 * rem,
                                    _ => 4.0 * rem,
                                };
                                el.top(sz(offset_y)).opacity(motion::lerp(0.25, 1.0, t))
                            },
                        ),
                ),
        );

        let reset = (!searching && self.page.resettable()).then(|| {
            div().occlude().child(
                Button::new("settings-reset-page")
                    .ghost()
                    .label(t!("settings.reset_page"))
                    .icon(lucide("rotate-ccw"))
                    .tooltip(t!("settings.reset_page_tooltip"))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.confirm_reset_page(window, cx)),
                    ),
            )
        });

        TitleBar::new()
            .h(sz(52.))
            .bg(theme.background)
            .border_b_1()
            .border_color(theme.border.opacity(0.7))
            .text_color(theme.foreground)
            .child(breadcrumb)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .pr_2()
                    .when_some(reset, |row, reset| row.child(reset)),
            )
            .into_any_element()
    }

    fn render_search_results(&self, query: &str, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let results = matching_pages(query);
        let mut body =
            v_flex().w_full().min_w_0().gap_5().child(
                h_flex()
                    .w_full()
                    .gap_3()
                    .items_start()
                    .child(
                        div()
                            .size(sz(40.))
                            .flex_none()
                            .rounded(theme.radius_lg)
                            .bg(theme.primary.opacity(0.14))
                            .text_color(theme.primary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(lucide("search").size(sz(20.))),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .font_bold()
                                    .text_size(sz(24.))
                                    .line_height(relative(1.15))
                                    .child(t!("settings.search_results")),
                            )
                            .child(div().text_sm().text_color(muted).child(
                                if results.is_empty() {
                                    t!("settings.search_empty_title").into_owned()
                                } else {
                                    t!("settings.search_count", count = results.len()).into_owned()
                                },
                            )),
                    ),
            );

        if results.is_empty() {
            body = body.child(
                settings_card(cx).child(
                    v_flex()
                        .w_full()
                        .items_center()
                        .gap_2()
                        .px_6()
                        .py_12()
                        .child(
                            div()
                                .size(sz(44.))
                                .rounded_full()
                                .bg(theme.secondary)
                                .text_color(muted)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(lucide("search").size(sz(20.))),
                        )
                        .child(
                            div()
                                .font_semibold()
                                .child(t!("settings.search_empty_title")),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(muted)
                                .child(t!("settings.search_empty_hint")),
                        ),
                ),
            );
        } else {
            body = body.child(v_flex().w_full().min_w_0().gap_2p5().children(
                results.into_iter().map(|page| {
                    h_flex()
                        .id(SharedString::from(format!(
                            "settings-search-{}",
                            page.key()
                        )))
                        .w_full()
                        .min_w_0()
                        .gap_4()
                        .items_center()
                        .px_4()
                        .py_3p5()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border.opacity(0.85))
                        .bg(theme.secondary.opacity(0.42))
                        .cursor_pointer()
                        .hover(|style| {
                            style
                                .bg(theme.secondary.opacity(0.78))
                                .border_color(theme.primary.opacity(0.35))
                        })
                        .active(|style| style.opacity(0.88))
                        .child(
                            div()
                                .size(sz(38.))
                                .flex_none()
                                .rounded(theme.radius_lg)
                                .bg(theme.primary.opacity(0.14))
                                .text_color(theme.primary)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(lucide(page.icon()).size(sz(19.))),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .child(
                                    div()
                                        .font_semibold()
                                        .text_color(theme.foreground)
                                        .child(page.title()),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .line_height(relative(1.4))
                                        .text_color(muted)
                                        .child(page.hint()),
                                ),
                        )
                        .child(
                            lucide("arrow-right")
                                .size(sz(18.))
                                .flex_none()
                                .text_color(muted),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.go_to_page(page, Some(window), cx)
                        }))
                }),
            ));
        }
        body.into_any_element()
    }

    #[inline(never)]
    fn render_appearance_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.clone();
        let mono = self.state.read(cx).settings.theme.clone();

        let mode_row =
            segmented(cx).children([AppearanceMode::Light, AppearanceMode::Dark].map(|mode| {
                let state = state.clone();
                let selected = mono.mode == mode;
                choice_button(
                    SharedString::from(format!("theme-mode-{}", mode.key())),
                    match mode {
                        AppearanceMode::Light => t!("settings.theme_mode_light"),
                        AppearanceMode::Dark => t!("settings.theme_mode_dark"),
                    },
                    selected,
                    cx,
                )
                .on_click(move |_, window, cx| {
                    state.update(cx, |s, cx| s.set_theme_mode(mode, Some(window), cx))
                })
            }));

        let motion_toggle = {
            let state = state.clone();
            settings_switch(
                "motion-effects-toggle",
                !mono.reduce_motion,
                t!("settings.theme_motion").to_string(),
                move |enabled, _, cx| {
                    let enabled = *enabled;
                    state.update(cx, |s, cx| {
                        s.update_theme_field(true, |theme| theme.reduce_motion = !enabled, cx)
                    });
                },
            )
        };

        let advanced_fx_toggle = {
            let state = state.clone();
            settings_switch(
                "advanced-visual-effects-toggle",
                mono.advanced_visual_effects,
                t!("settings.theme_advanced_fx").to_string(),
                move |enabled, _, cx| {
                    let enabled = *enabled;
                    state.update(cx, |s, cx| {
                        s.update_theme_field(
                            true,
                            |theme| theme.advanced_visual_effects = enabled,
                            cx,
                        )
                    });
                },
            )
        };

        section_group(
            t!("settings.theme").as_ref(),
            None,
            rows_card(
                vec![
                    settings_row(
                        t!("settings.theme_mode").as_ref(),
                        t!("settings.theme_mode_hint").as_ref(),
                        mode_row.into_any_element(),
                        cx,
                    )
                    .into_any_element(),
                    settings_row(
                        t!("settings.theme_motion").as_ref(),
                        t!("settings.theme_motion_hint").as_ref(),
                        motion_toggle.into_any_element(),
                        cx,
                    )
                    .into_any_element(),
                    settings_row(
                        t!("settings.theme_advanced_fx").as_ref(),
                        t!("settings.theme_advanced_fx_hint").as_ref(),
                        advanced_fx_toggle.into_any_element(),
                        cx,
                    )
                    .into_any_element(),
                ],
                cx,
            ),
            cx,
        )
        .into_any_element()
    }
    #[inline(never)]
    fn render_about_and_updates(&self, cx: &App) -> AnyElement {
        let state = self.state.clone();
        let s = self.state.read(cx);
        let update_channel = s.settings.update_channel;
        let auto_check_updates = s.settings.auto_check_updates;
        let auto_start = s.settings.auto_start;
        let auto_update = s.settings.auto_update;
        let update_installed = s.update.installed;
        let update_effective_channel = s.update.effective_channel(update_channel);
        let update_status = s.update.status.clone();
        let muted = cx.theme().muted_foreground;
        let data_dir = mono_core::storage::data_dir();
        let log_dir = crate::logging::log_dir();

        let update_channel_label = |ch: UpdateChannel| -> String {
            match ch {
                UpdateChannel::Stable => t!("updater.channel_stable").into_owned(),
                UpdateChannel::Nightly => t!("updater.channel_nightly").into_owned(),
            }
        };
        let update_channel_row = segmented(cx).children(UpdateChannel::ALL.iter().map(|&ch| {
            let state = state.clone();
            let selected = update_channel == ch;
            choice_button(
                SharedString::from(format!("upd-ch-{}", ch.key())),
                update_channel_label(ch),
                selected,
                cx,
            )
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_update_channel(ch, cx)))
        }));
        let auto_check_toggle = {
            let state = state.clone();
            settings_switch(
                "auto-upd",
                auto_check_updates,
                t!("updater.auto_check_title").to_string(),
                move |enabled, _, cx| {
                    let enabled = *enabled;
                    state.update(cx, |s, cx| s.set_auto_check_updates(enabled, cx))
                },
            )
        };
        let auto_start_toggle = {
            let state = state.clone();
            settings_switch(
                "auto-start",
                auto_start,
                t!("updater.auto_start_title").to_string(),
                move |enabled, _, cx| {
                    let enabled = *enabled;
                    state.update(cx, |s, cx| s.set_auto_start(enabled, cx))
                },
            )
        };
        let auto_update_toggle = {
            let state = state.clone();
            settings_switch(
                "auto-install",
                auto_update,
                t!("updater.auto_update_title").to_string(),
                move |enabled, _, cx| {
                    let enabled = *enabled;
                    state.update(cx, |s, cx| s.set_auto_update(enabled, cx))
                },
            )
        };

        let (update_hint, update_notes): (String, Option<String>) = match &update_status {
            UpdateStatus::Idle => (
                if update_installed {
                    t!("updater.status_idle").into_owned()
                } else {
                    t!("updater.status_unpacked").into_owned()
                },
                None,
            ),
            UpdateStatus::Checking => (t!("updater.status_checking").into_owned(), None),
            UpdateStatus::UpToDate => (t!("updater.status_up_to_date").into_owned(), None),
            UpdateStatus::Available { version, notes, .. } => (
                t!("updater.status_available", version = version).into_owned(),
                (!notes.trim().is_empty()).then(|| notes.clone()),
            ),
            UpdateStatus::ManualAvailable { version, notes, .. } => (
                t!("updater.status_manual_available", version = version).into_owned(),
                (!notes.trim().is_empty()).then(|| notes.clone()),
            ),
            UpdateStatus::Downloading {
                version,
                progress,
                notes,
            } => (
                t!(
                    "updater.status_downloading",
                    version = version,
                    progress = progress
                )
                .into_owned(),
                (!notes.trim().is_empty()).then(|| notes.clone()),
            ),
            UpdateStatus::ReadyToRestart { version, notes, .. } => (
                t!("updater.status_ready", version = version).into_owned(),
                (!notes.trim().is_empty()).then(|| notes.clone()),
            ),
            UpdateStatus::Applying { version } => (
                t!("updater.status_applying", version = version).into_owned(),
                None,
            ),
            UpdateStatus::Error(err) => {
                (t!("updater.status_error", error = err).into_owned(), None)
            }
        };

        let update_actions: AnyElement = match &update_status {
            UpdateStatus::Idle | UpdateStatus::UpToDate | UpdateStatus::Error(_) => {
                let state = state.clone();
                Button::new("check-updates")
                    .icon(lucide("refresh-cw"))
                    .label(t!("updater.check_now"))
                    .outline()
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.check_for_updates(true, cx))
                    })
                    .into_any_element()
            }
            UpdateStatus::Checking => Button::new("check-updates-busy")
                .label(t!("updater.checking"))
                .outline()
                .loading(true)
                .disabled(true)
                .into_any_element(),
            UpdateStatus::Available { .. } => h_flex()
                .gap_2()
                .child({
                    let state = state.clone();
                    Button::new("download-update")
                        .icon(lucide("download"))
                        .label(t!("updater.download"))
                        .primary()
                        .on_click(move |_, _, cx| state.update(cx, |s, cx| s.download_update(cx)))
                })
                .child({
                    let state = state.clone();
                    Button::new("recheck-updates")
                        .icon(lucide("refresh-cw"))
                        .outline()
                        .tooltip(t!("updater.check_now"))
                        .on_click(move |_, _, cx| {
                            state.update(cx, |s, cx| s.check_for_updates(true, cx))
                        })
                })
                .into_any_element(),
            UpdateStatus::ManualAvailable { release_url, .. } => {
                let url = release_url.clone();
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("open-release-url")
                            .icon(lucide("external-link"))
                            .label(t!("updater.open_release"))
                            .primary()
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    )
                    .child({
                        let state = state.clone();
                        Button::new("recheck-updates-manual")
                            .icon(lucide("refresh-cw"))
                            .outline()
                            .tooltip(t!("updater.check_now"))
                            .on_click(move |_, _, cx| {
                                state.update(cx, |s, cx| s.check_for_updates(true, cx))
                            })
                    })
                    .into_any_element()
            }
            UpdateStatus::Downloading { progress, .. } => Button::new("downloading-update")
                .label(t!("updater.badge_downloading", progress = progress))
                .outline()
                .loading(true)
                .disabled(true)
                .into_any_element(),
            UpdateStatus::ReadyToRestart { .. } => {
                let state = state.clone();
                Button::new("restart-update")
                    .icon(lucide("refresh-cw"))
                    .label(t!("updater.restart_to_update"))
                    .primary()
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.apply_update_and_restart(cx))
                    })
                    .into_any_element()
            }
            UpdateStatus::Applying { .. } => Button::new("applying-update")
                .label(t!("updater.applying"))
                .primary()
                .loading(true)
                .disabled(true)
                .into_any_element(),
        };

        let update_notes_preview = update_notes.map(|raw| {
            let trimmed: String = raw
                .lines()
                .filter(|l| {
                    let t = l.trim();
                    !t.starts_with("<details")
                        && !t.starts_with("</details")
                        && !t.starts_with("<summary")
                        && !t.starts_with("</summary")
                        && !t.starts_with("**Compare**:")
                })
                .take(8)
                .collect::<Vec<_>>()
                .join("\n")
                .trim()
                .to_string();
            div()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .px_3()
                .py_2p5()
                .rounded(cx.theme().radius)
                .bg(cx.theme().secondary)
                .text_xs()
                .text_color(muted)
                .child(trimmed)
        });

        let track_badge = match crate::updater::track_from_channel(&update_effective_channel) {
            "nightly" => Tag::secondary()
                .small()
                .child(t!("updater.channel_nightly").into_owned()),
            _ => Tag::secondary()
                .small()
                .child(t!("updater.channel_stable").into_owned()),
        };

        let about_update_card = v_flex()
            .w_full()
            .min_w_0()
            .px_5()
            .py_4()
            .gap_3()
            .rounded(cx.theme().radius_lg)
            .border_1()
            .border_color(cx.theme().border.opacity(0.85))
            .bg(cx.theme().secondary.opacity(0.55))
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .flex_wrap()
                    .justify_between()
                    .gap_x_4()
                    .gap_y_3()
                    .items_center()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(sz(200.))
                            .gap_1()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .font_semibold()
                                            .child(format!("Mono {}", crate::APP_VERSION)),
                                    )
                                    .child(track_badge),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .text_sm()
                                    .line_height(relative(1.4))
                                    .text_color(muted)
                                    .child(update_hint),
                            ),
                    )
                    .child(div().flex_none().max_w_full().child(update_actions)),
            )
            .when_some(update_notes_preview, |d, preview| d.child(preview));

        let updates_card = rows_card(
            vec![
                settings_row(
                    t!("updater.channel_title").as_ref(),
                    &t!("updater.channel_hint", channel = update_effective_channel),
                    update_channel_row.into_any_element(),
                    cx,
                )
                .into_any_element(),
                settings_row(
                    t!("updater.auto_check_title").as_ref(),
                    t!("updater.auto_check_hint").as_ref(),
                    auto_check_toggle.into_any_element(),
                    cx,
                )
                .into_any_element(),
                settings_row(
                    t!("updater.auto_update_title").as_ref(),
                    t!("updater.auto_update_hint").as_ref(),
                    auto_update_toggle.into_any_element(),
                    cx,
                )
                .into_any_element(),
            ],
            cx,
        );

        let startup_card = rows_card(
            vec![
                settings_row(
                    t!("updater.auto_start_title").as_ref(),
                    t!("updater.auto_start_hint").as_ref(),
                    auto_start_toggle.into_any_element(),
                    cx,
                )
                .into_any_element(),
            ],
            cx,
        );

        let data_card = rows_card(
            vec![
                settings_row(
                    t!("settings.data_title").as_ref(),
                    &t!("settings.data_dir", path = data_dir.display()),
                    h_flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            Button::new("open-data")
                                .icon(lucide("folder-open"))
                                .label(t!("settings.open_data"))
                                .outline()
                                .on_click(move |_, _, cx| cx.open_with_system(&data_dir)),
                        )
                        .child(
                            Button::new("open-logs")
                                .icon(lucide("file-text"))
                                .label(t!("settings.open_logs"))
                                .outline()
                                .on_click(move |_, _, cx| cx.open_with_system(&log_dir)),
                        )
                        .into_any_element(),
                    cx,
                )
                .into_any_element(),
            ],
            cx,
        );

        v_flex()
            .w_full()
            .min_w_0()
            .gap_7()
            .child(section_group(
                t!("settings.section_updates").as_ref(),
                None,
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap_3()
                    .child(about_update_card)
                    .child(updates_card),
                cx,
            ))
            .child(section_group(
                t!("settings.section_startup").as_ref(),
                None,
                startup_card,
                cx,
            ))
            .child(section_group(
                t!("settings.section_data").as_ref(),
                None,
                data_card,
                cx,
            ))
            .into_any_element()
    }

    #[inline(never)]
    fn render_peq_section(&self, cx: &App) -> AnyElement {
        let state = self.state.clone();
        let s = self.state.read(cx);
        let eq = s.settings.eq.clone();
        let auto_dev = s.settings.auto_switch_device_eq;
        let active_dev = s.active_output_device();
        let saved_devices: Vec<String> = s.settings.device_eq_profiles.keys().cloned().collect();
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let primary = theme.primary;
        let warning = theme.warning;

        let eq_toggle = {
            let state = state.clone();
            settings_switch(
                "eq-enabled",
                eq.enabled,
                t!("settings.eq_enable").to_string(),
                move |enabled, _, cx| {
                    let enabled = *enabled;
                    state.update(cx, |s, cx| s.set_eq_enabled(enabled, cx))
                },
            )
        };

        let auto_dev_toggle = {
            let state = state.clone();
            settings_switch(
                "eq-device-auto",
                auto_dev,
                t!("settings.eq_auto_device").to_string(),
                move |enabled, _, cx| {
                    let enabled = *enabled;
                    state.update(cx, |s, cx| s.set_auto_switch_device_eq(enabled, cx))
                },
            )
        };

        let device_hint = match &active_dev {
            Some(dev) => t!(
                "settings.eq_auto_device_hint_active",
                device = dev,
                count = saved_devices.len()
            )
            .into_owned(),
            None => t!("settings.eq_auto_device_hint").into_owned(),
        };

        // Preset row + Import AutoEQ + Reset
        let presets_row = h_flex()
            .w_full()
            .flex_wrap()
            .gap_2()
            .items_center()
            .children(EQ_PRESETS.iter().map(|preset| {
                let state = state.clone();
                let id = preset.id;
                let selected = eq.preset.as_deref() == Some(id);
                Button::new(SharedString::from(format!("eq-preset-{id}")))
                    .small()
                    .label(super::audio_controls::eq_preset_label(id))
                    .animated_selection(selected, cx)
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.apply_eq_preset(id, cx));
                    })
            }))
            .child({
                let state = state.clone();
                Button::new("eq-import-autoeq")
                    .small()
                    .outline()
                    .icon(lucide("file-text"))
                    .label(t!("settings.eq_import_autoeq"))
                    .on_click(move |_, window, cx| {
                        open_autoeq_import_dialog(state.clone(), window, cx);
                    })
            })
            .child({
                let state = state.clone();
                Button::new("eq-reset")
                    .small()
                    .outline()
                    .label(t!("settings.eq_reset"))
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.reset_eq(cx)))
            });

        // Preamp control
        let preamp = eq.preamp_db;
        let preamp_controls = h_flex()
            .gap_1p5()
            .items_center()
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(t!("settings.eq_preamp")),
            )
            .child({
                let state = state.clone();
                Button::new("eq-preamp-m1")
                    .xsmall()
                    .outline()
                    .label("-1")
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_eq_preamp(preamp - 1.0, cx))
                    })
            })
            .child({
                let state = state.clone();
                Button::new("eq-preamp-m05")
                    .xsmall()
                    .outline()
                    .label("-0.5")
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_eq_preamp(preamp - 0.5, cx))
                    })
            })
            .child({
                let state = state.clone();
                Button::new("eq-preamp-val")
                    .xsmall()
                    .ghost()
                    .label(format!("{preamp:+.1} dB"))
                    .tooltip(t!("settings.eq_click_reset_zero"))
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_eq_preamp(0.0, cx)))
            })
            .child({
                let state = state.clone();
                Button::new("eq-preamp-p05")
                    .xsmall()
                    .outline()
                    .label("+0.5")
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_eq_preamp(preamp + 0.5, cx))
                    })
            })
            .child({
                let state = state.clone();
                Button::new("eq-preamp-p1")
                    .xsmall()
                    .outline()
                    .label("+1")
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_eq_preamp(preamp + 1.0, cx))
                    })
            });

        // Visual 10-band (or imported N-band) equalizer strip
        let half_h = 46.0_f32;
        let band_cols = h_flex()
            .w_full()
            .flex_wrap()
            .justify_between()
            .gap_1p5()
            .children(eq.bands.iter().enumerate().map(|(idx, band)| {
                let state_up = state.clone();
                let state_dn = state.clone();
                let state_zero = state.clone();
                let gain = band.gain_db;
                let frac = (gain.abs() / 12.0).clamp(0.0, 1.0);
                let bar_px = (frac * half_h).max(if gain.abs() > 0.05 { 2.0 } else { 0.0 });
                let pos_h = if gain > 0.0 { bar_px } else { 0.0 };
                let neg_h = if gain < 0.0 { bar_px } else { 0.0 };
                let bar_color = if !eq.enabled {
                    muted.opacity(0.45)
                } else if gain >= 0.0 {
                    primary
                } else {
                    warning
                };

                v_flex()
                    .w(sz(58.))
                    .items_center()
                    .gap_1()
                    .py_2()
                    .px_1()
                    .rounded(theme.radius)
                    .bg(theme.secondary.opacity(0.45))
                    .child(
                        Button::new(SharedString::from(format!("eq-b-up-{idx}")))
                            .xsmall()
                            .ghost()
                            .icon(lucide("plus"))
                            .on_click(move |_, _, cx| {
                                state_up.update(cx, |s, cx| s.set_eq_band_gain(idx, gain + 1.0, cx))
                            }),
                    )
                    // Vertical bipolar meter
                    .child(
                        v_flex()
                            .w(sz(10.))
                            .h(sz(half_h * 2.0 + 2.0))
                            .rounded_full()
                            .bg(theme.border.opacity(0.65))
                            .overflow_hidden()
                            .items_center()
                            .child(
                                div().w_full().h(sz(half_h)).flex().items_end().child(
                                    div().w_full().bg(bar_color).with_spring(
                                        SharedString::from(format!("eq-bar-pos-{idx}")),
                                        SpringAnimation::new(SPRING_SILK)
                                            .to(pos_h)
                                            .with_epsilon(0.15),
                                        |bar, h| bar.h(sz(h.max(0.))),
                                    ),
                                ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(sz(2.))
                                    .bg(theme.muted_foreground.opacity(0.5)),
                            )
                            .child(
                                div().w_full().h(sz(half_h)).flex().items_start().child(
                                    div().w_full().bg(bar_color).with_spring(
                                        SharedString::from(format!("eq-bar-neg-{idx}")),
                                        SpringAnimation::new(SPRING_SILK)
                                            .to(neg_h)
                                            .with_epsilon(0.15),
                                        |bar, h| bar.h(sz(h.max(0.))),
                                    ),
                                ),
                            ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("eq-b-dn-{idx}")))
                            .xsmall()
                            .ghost()
                            .icon(lucide("minus"))
                            .on_click(move |_, _, cx| {
                                state_dn.update(cx, |s, cx| s.set_eq_band_gain(idx, gain - 1.0, cx))
                            }),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("eq-b-val-{idx}")))
                            .text_size(sz(11.))
                            .font_semibold()
                            .text_color(if gain.abs() > 0.05 && eq.enabled {
                                theme.foreground
                            } else {
                                muted
                            })
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                state_zero.update(cx, |s, cx| s.set_eq_band_gain(idx, 0.0, cx))
                            })
                            .child(format!("{gain:+.1}")),
                    )
                    .child(
                        div()
                            .text_size(sz(11.))
                            .text_color(muted)
                            .child(format_eq_freq(band.freq_hz)),
                    )
                    .child(
                        div()
                            .text_size(sz(10.))
                            .text_color(muted.opacity(0.75))
                            .child(format!("Q{:.1}", band.q)),
                    )
            }));

        let device_chips = (!saved_devices.is_empty()).then(|| {
            h_flex()
                .w_full()
                .flex_wrap()
                .gap_2()
                .items_center()
                .children(saved_devices.iter().enumerate().map(|(i, dev)| {
                    let state = state.clone();
                    let dev_del = dev.clone();
                    let is_active = active_dev.as_deref() == Some(dev.as_str());
                    h_flex()
                        .gap_1()
                        .pl_2p5()
                        .pr_1()
                        .py_1()
                        .items_center()
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(if is_active {
                            primary.opacity(0.6)
                        } else {
                            theme.border
                        })
                        .bg(theme.secondary)
                        .child(
                            div()
                                .text_xs()
                                .max_w(sz(220.))
                                .truncate()
                                .child(dev.clone()),
                        )
                        .child(
                            Button::new(SharedString::from(format!("eq-rm-dev-{i}")))
                                .ghost()
                                .xsmall()
                                .icon(lucide("x"))
                                .on_click(move |_, _, cx| {
                                    let d = dev_del.clone();
                                    state.update(cx, |s, cx| s.delete_device_eq_profile(&d, cx));
                                }),
                        )
                }))
                .into_any_element()
        });

        let auto_device_block = v_flex()
            .w_full()
            .min_w_0()
            .child(
                settings_row(
                    t!("settings.eq_auto_device").as_ref(),
                    &device_hint,
                    auto_dev_toggle.into_any_element(),
                    cx,
                )
                .into_any_element(),
            )
            .when_some(device_chips, |column, chips| {
                column.child(div().w_full().px_5().pb_4().child(chips))
            });

        let eq_card = rows_card(
            vec![
                settings_row(
                    t!("settings.eq_enable").as_ref(),
                    t!("settings.eq_enable_hint").as_ref(),
                    eq_toggle.into_any_element(),
                    cx,
                )
                .into_any_element(),
                auto_device_block.into_any_element(),
            ],
            cx,
        );

        let bands_card = settings_card(cx).child(
            v_flex()
                .w_full()
                .min_w_0()
                .p_5()
                .gap_4()
                .child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .justify_between()
                        .gap_3()
                        .items_center()
                        .child(div().font_semibold().child(t!("settings.eq_presets_title")))
                        .child(preamp_controls),
                )
                .child(presets_row)
                .child(band_cols),
        );

        v_flex()
            .w_full()
            .min_w_0()
            .gap_7()
            .child(section_group(
                t!("settings.eq_section").as_ref(),
                Some(t!("settings.eq_section_hint").as_ref()),
                eq_card,
                cx,
            ))
            .child(section_group(
                t!("settings.eq_bands_title").as_ref(),
                None,
                bands_card,
                cx,
            ))
            .into_any_element()
    }

    fn render_sources_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.clone();
        let s = self.state.read(cx);
        let id = ProviderId::LOCAL;
        let local_folders = s.local_folders.clone();
        let local_count = s.local_track_count;
        let local_scanning = s.local_scanning;
        let local_enriching = s.local_enriching;
        let muted = cx.theme().muted_foreground;
        let online_providers: Vec<ProviderId> = s
            .available_providers()
            .into_iter()
            .filter(|&pid| s.provider_caps(pid).requires_login)
            .collect();
        let connected_platforms = online_providers
            .iter()
            .filter(|&&pid| {
                s.account(pid)
                    .is_some_and(|a| a.user.is_some() && !a.expired)
            })
            .count();
        let accounts_summary = t!(
            "accounts.connected_summary",
            connected = connected_platforms,
            total = online_providers.len()
        )
        .into_owned();
        let open_accounts = self.open_accounts.clone();

        let accounts_card = settings_card(cx).child(
            h_flex()
                .w_full()
                .min_w_0()
                .flex_wrap()
                .justify_between()
                .gap_4()
                .items_center()
                .px_5()
                .py_4()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(sz(220.))
                        .gap_3()
                        .items_center()
                        .child(
                            div()
                                .size(sz(40.))
                                .flex_none()
                                .rounded(cx.theme().radius_lg)
                                .bg(cx.theme().primary.opacity(0.14))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(cx.theme().primary)
                                .child(lucide("users").size(sz(20.))),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .child(div().font_semibold().child(t!("accounts.title")))
                                .child(div().text_sm().text_color(muted).child(accounts_summary)),
                        ),
                )
                .child(
                    Button::new("open-accounts-window")
                        .icon(lucide("external-link"))
                        .outline()
                        .label(t!("accounts.manage_btn"))
                        .on_click(move |_, _, cx| (open_accounts)(cx)),
                ),
        );

        let status_text = if local_scanning {
            t!("settings.scanning_folders").into_owned()
        } else if local_enriching {
            t!("settings.local_scanning", count = local_count).into_owned()
        } else if local_folders.is_empty() {
            t!("settings.no_folders").into_owned()
        } else {
            t!(
                "settings.folder_summary",
                folders = local_folders.len(),
                songs = local_count
            )
            .into_owned()
        };

        let folder_rows = v_flex()
            .w_full()
            .gap_2()
            .children(local_folders.iter().map(|path| {
                let p_remove = path.clone();
                let state = state.clone();
                let label = path.display().to_string();
                h_flex()
                    .w_full()
                    .px_3()
                    .py_2()
                    .gap_3()
                    .items_center()
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().secondary.opacity(0.8))
                    .border_1()
                    .border_color(cx.theme().border.opacity(0.6))
                    .child(lucide("folder").small().text_color(muted))
                    .child(div().flex_1().min_w_0().text_sm().truncate().child(label))
                    .child(
                        Button::new(SharedString::from(format!("rm-dir-{}", path.display())))
                            .icon(lucide("trash"))
                            .ghost()
                            .xsmall()
                            .tooltip(t!("settings.remove_folder"))
                            .on_click(move |_, _, cx| {
                                let p = p_remove.clone();
                                state.update(cx, |s, cx| s.remove_local_folder(p, cx));
                            }),
                    )
            }));

        let state_scan = state.clone();
        let local_card = settings_card(cx).child(
            v_flex()
                .w_full()
                .min_w_0()
                .px_5()
                .py_4()
                .gap_4()
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .flex_wrap()
                        .justify_between()
                        .gap_4()
                        .items_center()
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w(sz(220.))
                                .gap_3()
                                .items_center()
                                .child(badge(id))
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_1()
                                        .child(div().font_semibold().child(status_text)),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_wrap()
                                .gap_2()
                                .items_center()
                                .child(
                                    Button::new("local-rescan")
                                        .icon(lucide("refresh-cw"))
                                        .label(t!("tracks.rescan"))
                                        .outline()
                                        .disabled(local_scanning || local_folders.is_empty())
                                        .on_click(move |_, _, cx| {
                                            state_scan.update(cx, |s, cx| s.rescan_local(cx));
                                        }),
                                )
                                .child(
                                    Button::new("local-add-folder")
                                        .icon(lucide("folder-plus"))
                                        .label(t!("tracks.add_folder"))
                                        .primary()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            pick_local_folders_for(this.state.clone(), cx)
                                        })),
                                ),
                        ),
                )
                .when(!local_folders.is_empty(), |d| d.child(folder_rows))
                .when(local_folders.is_empty(), |d| {
                    d.child(
                        div()
                            .w_full()
                            .text_xs()
                            .line_height(relative(1.45))
                            .text_color(muted)
                            .child(t!("settings.local_formats")),
                    )
                }),
        );

        v_flex()
            .w_full()
            .min_w_0()
            .gap_7()
            .child(section_group(
                t!("settings.section_accounts").as_ref(),
                None,
                accounts_card,
                cx,
            ))
            .child(section_group(
                t!("settings.section_local").as_ref(),
                None,
                local_card,
                cx,
            ))
            .into_any_element()
    }

    fn render_playback_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.clone();
        let s = self.state.read(cx);
        let quality = s.settings.quality;
        let output_device = s.settings.output_device.clone();
        let asio_device = s.settings.asio_device.clone();
        let active_output_device = s.active_output_device();
        let output_mode = s.settings.output_mode;
        let crossfade_ms = s.settings.crossfade_ms;
        let rg_mode = s.settings.replay_gain_mode;
        let prefer_local_lossless = s.settings.prefer_local_lossless;
        let signal_path = s.status.signal_path.clone();
        let audio_cache_mb = s.settings.audio_cache_mb;
        let cache_stats = s.audio_cache_stats();
        let row =
            |label: &str, hint: &str, control: AnyElement| settings_row(label, hint, control, cx);
        // ---- Playback
        let is_asio_mode = output_mode == OutputMode::Asio;
        let asio_drivers = if is_asio_mode {
            mono_audio::list_asio_devices()
        } else {
            Vec::new()
        };
        let output_device_title = if is_asio_mode {
            t!("settings.asio_driver")
        } else {
            t!("settings.output_device")
        };
        let output_device_hint = if is_asio_mode {
            if signal_path.output_mode == OutputMode::Asio {
                let dev = active_output_device
                    .as_deref()
                    .or(asio_device.as_deref())
                    .unwrap_or("ASIO");
                t!("settings.asio_device_active_hint", device = dev).into_owned()
            } else if asio_drivers.is_empty() {
                t!("settings.asio_no_drivers_hint").into_owned()
            } else {
                t!("settings.asio_device_hint").into_owned()
            }
        } else {
            match (&output_device, &active_output_device) {
                (None, Some(active)) => {
                    t!("settings.output_device_follow_hint", device = active).into_owned()
                }
                (None, None) => t!("settings.output_device_follow_empty_hint").into_owned(),
                (Some(selected), Some(active)) if selected != active => {
                    t!("settings.output_device_fallback_hint", device = active).into_owned()
                }
                (Some(_), _) => t!("settings.output_device_pinned_hint").into_owned(),
            }
        };
        let output_device_control: AnyElement = if is_asio_mode {
            let state_pick = state.clone();
            let state_panel = state.clone();
            let current_asio = asio_device.clone();
            let asio_label = asio_device.clone().unwrap_or_else(|| {
                if asio_drivers.is_empty() {
                    t!("settings.asio_no_drivers").into_owned()
                } else {
                    t!("settings.asio_device_auto").into_owned()
                }
            });
            h_flex()
                .gap_2()
                .items_center()
                .child(
                    Button::new("asio-device-picker")
                        .outline()
                        .icon(lucide("volume-2"))
                        .label(asio_label)
                        .max_w(sz(260.))
                        .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                            let drivers = mono_audio::list_asio_devices();
                            let state_auto = state_pick.clone();
                            let mut menu = menu.item(
                                PopupMenuItem::new(t!("settings.asio_device_auto"))
                                    .checked(current_asio.is_none())
                                    .on_click(move |_, _, cx| {
                                        state_auto.update(cx, |s, cx| s.set_asio_device(None, cx))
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
                                    let st = state_pick.clone();
                                    let name = drv.name.clone();
                                    let checked = current_asio.as_deref() == Some(name.as_str());
                                    menu = menu.item(
                                        PopupMenuItem::new(drv.name).checked(checked).on_click(
                                            move |_, _, cx| {
                                                let name = name.clone();
                                                st.update(cx, |s, cx| {
                                                    s.set_asio_device(Some(name), cx)
                                                })
                                            },
                                        ),
                                    );
                                }
                            }
                            menu
                        }),
                )
                .when(signal_path.output_mode == OutputMode::Asio, |h| {
                    h.child(
                        Button::new("asio-control-panel")
                            .outline()
                            .icon(lucide("sliders-horizontal"))
                            .label(t!("settings.asio_control_panel"))
                            .on_click(move |_, _, cx| {
                                state_panel.read(cx).open_asio_control_panel();
                            }),
                    )
                })
                .into_any_element()
        } else {
            let output_device_label = output_device
                .clone()
                .unwrap_or_else(|| t!("settings.output_device_system").into_owned());
            let state = state.clone();
            let current_choice = output_device.clone();
            Button::new("output-device-picker")
                .outline()
                .icon(lucide("volume-2"))
                .label(output_device_label)
                .max_w(sz(300.))
                .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                    let devices = mono_audio::list_output_devices();
                    let state_sys = state.clone();
                    let mut menu = menu.item(
                        PopupMenuItem::new(t!("settings.output_device_system"))
                            .checked(current_choice.is_none())
                            .on_click(move |_, _, cx| {
                                state_sys.update(cx, |s, cx| s.set_output_device(None, cx))
                            }),
                    );
                    if !devices.is_empty() {
                        menu = menu.separator();
                    }
                    for dev in devices {
                        let state = state.clone();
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
                                state.update(cx, |s, cx| s.set_output_device(Some(name), cx))
                            },
                        ));
                    }
                    menu
                })
                .into_any_element()
        };

        let wasapi_supported = mono_audio::supports_wasapi_exclusive();
        let asio_supported = mono_audio::supports_asio();
        let output_mode_hint = if !wasapi_supported && !asio_supported {
            t!("settings.wasapi_unsupported_hint").into_owned()
        } else if let Some(reason) = &signal_path.exclusive_fallback {
            if output_mode == OutputMode::Asio {
                t!("signal_path.asio_fallback_reason", reason = reason).into_owned()
            } else {
                t!("signal_path.fallback_reason", reason = reason).into_owned()
            }
        } else if signal_path.bit_perfect {
            t!(
                "settings.wasapi_active_bp_hint",
                rate = super::audio_controls::format_sample_rate(
                    signal_path.output_sample_rate.unwrap_or(0)
                ),
                fmt = signal_path.output_sample_format.as_deref().unwrap_or("PCM")
            )
            .into_owned()
        } else if signal_path.output_mode == OutputMode::Asio {
            t!("settings.asio_active_dsp_hint").into_owned()
        } else if signal_path.output_mode == OutputMode::WasapiExclusive {
            t!("settings.wasapi_active_dsp_hint").into_owned()
        } else if output_mode == OutputMode::Asio {
            t!("settings.asio_hint").into_owned()
        } else {
            t!("settings.output_mode_hint").into_owned()
        };
        let output_mode_modes = [
            (
                OutputMode::Shared,
                "shared",
                t!("settings.mode_shared"),
                true,
            ),
            (
                OutputMode::WasapiExclusive,
                "wasapi",
                t!("settings.mode_wasapi"),
                wasapi_supported,
            ),
            (
                OutputMode::Asio,
                "asio",
                t!("settings.mode_asio"),
                asio_supported,
            ),
        ];
        let output_mode_toggle = segmented(cx).children(output_mode_modes.into_iter().map(
            |(mode, key, label, supported)| {
                let state = state.clone();
                let selected = output_mode == mode;
                choice_button(
                    SharedString::from(format!("output-mode-{key}")),
                    label,
                    selected,
                    cx,
                )
                .disabled(!supported)
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_output_mode(mode, cx)))
            },
        ));

        let crossfade_row =
            segmented(cx).children(super::audio_controls::CROSSFADE_OPTIONS.iter().map(|&ms| {
                let state = state.clone();
                let label = if ms == 0 {
                    t!("settings.gapless_0s").into_owned()
                } else {
                    super::audio_controls::format_crossfade_short(ms)
                };
                let selected = crossfade_ms == ms;
                choice_button(
                    SharedString::from(format!("xfade-{ms}")),
                    label,
                    selected,
                    cx,
                )
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_crossfade_ms(ms, cx)))
            }));

        let replay_gain_row = segmented(cx).children(ReplayGainMode::ALL.iter().map(|&mode| {
            let state = state.clone();
            let selected = rg_mode == mode;
            let key = match mode {
                ReplayGainMode::Off => "off",
                ReplayGainMode::Track => "track",
                ReplayGainMode::Album => "album",
            };
            choice_button(
                SharedString::from(format!("rg-{key}")),
                super::audio_controls::replay_gain_mode_label(mode),
                selected,
                cx,
            )
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_replay_gain_mode(mode, cx)))
        }));

        let local_takeover_toggle = {
            let state = state.clone();
            settings_switch(
                "takeover-local-lossless",
                prefer_local_lossless,
                t!("settings.local_takeover").to_string(),
                move |enabled, _, cx| {
                    let enabled = *enabled;
                    state.update(cx, |s, cx| s.set_prefer_local_lossless(enabled, cx))
                },
            )
        };

        let quality_row = segmented(cx).children(Quality::ALL.iter().map(|&q| {
            let state = state.clone();
            choice_button(
                SharedString::from(format!("q-{}", q.label())),
                q.label(),
                q == quality,
                cx,
            )
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_quality(q, cx)))
        }));

        let cache_limits: [(u64, String); 5] = [
            (0, t!("settings.cache_off").into_owned()),
            (256, "256 MB".into()),
            (512, "512 MB".into()),
            (1024, "1 GB".into()),
            (2048, "2 GB".into()),
        ];
        let cache_used_mb = cache_stats.bytes as f64 / (1024.0 * 1024.0);
        let cache_hint = if cache_stats.files == 0 {
            t!("settings.cache_empty_hint").into_owned()
        } else {
            t!(
                "settings.cache_used_hint",
                files = cache_stats.files,
                mb = format!("{cache_used_mb:.1}")
            )
            .into_owned()
        };
        let cache_controls = h_flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .child(
                segmented(cx).children(cache_limits.iter().map(|(mb, label)| {
                    let state = state.clone();
                    let mb = *mb;
                    let selected = audio_cache_mb == mb;
                    choice_button(
                        SharedString::from(format!("cache-{mb}")),
                        label.clone(),
                        selected,
                        cx,
                    )
                    .on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| s.set_audio_cache_mb(mb, cx))
                    })
                })),
            )
            .child({
                let state = state.clone();
                Button::new("clear-audio-cache")
                    .label(t!("common.clear"))
                    .outline()
                    .disabled(cache_stats.files == 0)
                    .on_click(move |_, _, cx| state.update(cx, |s, cx| s.clear_audio_cache(cx)))
            });

        let output_card = rows_card(
            vec![
                row(
                    t!("settings.output_mode").as_ref(),
                    &output_mode_hint,
                    output_mode_toggle.into_any_element(),
                )
                .into_any_element(),
                row(
                    output_device_title.as_ref(),
                    &output_device_hint,
                    output_device_control,
                )
                .into_any_element(),
                row(
                    t!("settings.quality").as_ref(),
                    t!("settings.quality_hint").as_ref(),
                    quality_row.into_any_element(),
                )
                .into_any_element(),
            ],
            cx,
        );
        let experience_card = rows_card(
            vec![
                row(
                    t!("settings.gapless_crossfade").as_ref(),
                    t!("settings.gapless_crossfade_hint").as_ref(),
                    crossfade_row.into_any_element(),
                )
                .into_any_element(),
                row(
                    t!("settings.replay_gain").as_ref(),
                    t!("settings.replay_gain_hint").as_ref(),
                    replay_gain_row.into_any_element(),
                )
                .into_any_element(),
                row(
                    t!("settings.local_takeover").as_ref(),
                    t!("settings.local_takeover_hint").as_ref(),
                    local_takeover_toggle.into_any_element(),
                )
                .into_any_element(),
            ],
            cx,
        );
        let cache_card = rows_card(
            vec![
                row(
                    t!("settings.audio_cache").as_ref(),
                    &cache_hint,
                    cache_controls.into_any_element(),
                )
                .into_any_element(),
            ],
            cx,
        );

        v_flex()
            .w_full()
            .min_w_0()
            .gap_7()
            .child(section_group(
                t!("settings.section_output").as_ref(),
                None,
                output_card,
                cx,
            ))
            .child(section_group(
                t!("settings.section_experience").as_ref(),
                None,
                experience_card,
                cx,
            ))
            .child(section_group(
                t!("settings.section_cache").as_ref(),
                None,
                cache_card,
                cx,
            ))
            .into_any_element()
    }

    fn render_desktop_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.clone();
        let s = self.state.read(cx);
        let close_to_tray = s.settings.close_to_tray;
        let file_associations = s.has_file_associations();
        let default_player = s.is_default_player();
        let not_default_for = s.not_default_for.clone();
        let global_hotkeys = s.settings.global_hotkeys;

        let close_behavior_row = segmented(cx).children(
            [
                (true, t!("settings.minimize_to_tray")),
                (false, t!("settings.quit_directly")),
            ]
            .into_iter()
            .map(|(tray, label)| {
                let state = state.clone();
                choice_button(
                    if tray { "close-tray" } else { "close-quit" },
                    label,
                    close_to_tray == tray,
                    cx,
                )
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_close_to_tray(tray, cx)))
            }),
        );

        let hotkeys_toggle = {
            let state = state.clone();
            settings_switch(
                "global-hotkeys",
                global_hotkeys,
                t!("settings.global_hotkeys").to_string(),
                move |enabled, _, cx| {
                    let enabled = *enabled;
                    state.update(cx, |s, cx| s.set_global_hotkeys(enabled, cx))
                },
            )
        };

        let mut window_rows = vec![
            settings_row(
                t!("settings.close_behavior").as_ref(),
                t!("settings.close_behavior_hint").as_ref(),
                close_behavior_row.into_any_element(),
                cx,
            )
            .into_any_element(),
        ];
        if cfg!(windows) {
            let state = state.clone();
            window_rows.push(
                settings_row(
                    t!("settings.file_associations").as_ref(),
                    t!("settings.file_associations_hint").as_ref(),
                    settings_switch(
                        "file-associations",
                        file_associations,
                        t!("settings.file_associations").to_string(),
                        move |enabled, _, cx| {
                            let enabled = *enabled;
                            state.update(cx, |s, cx| s.set_file_associations(enabled, cx))
                        },
                    )
                    .into_any_element(),
                    cx,
                )
                .into_any_element(),
            );
            let hint = if !default_player {
                t!("settings.default_player_hint")
            } else if not_default_for.is_empty() {
                t!("settings.default_player_all")
            } else {
                t!(
                    "settings.default_player_locked",
                    formats = format_list(&not_default_for)
                )
            };
            let state = self.state.clone();
            let controls = h_flex()
                .gap_3()
                .items_center()
                .when(!not_default_for.is_empty(), |d| {
                    d.child(
                        Button::new("default-apps")
                            .outline()
                            .label(t!("settings.set_default_app"))
                            .on_click(|_, _, cx| cx.open_url(crate::file_open::DEFAULT_APPS_URL)),
                    )
                })
                .child(settings_switch(
                    "default-player",
                    default_player,
                    t!("settings.default_player").to_string(),
                    move |enabled, _, cx| {
                        let enabled = *enabled;
                        state.update(cx, |s, cx| s.set_default_player(enabled, cx))
                    },
                ));
            window_rows.push(
                settings_row(
                    t!("settings.default_player").as_ref(),
                    hint.as_ref(),
                    controls.into_any_element(),
                    cx,
                )
                .into_any_element(),
            );
        }
        let window_card = rows_card(window_rows, cx);

        let hotkeys_block = v_flex()
            .w_full()
            .min_w_0()
            .child(
                settings_row(
                    t!("settings.global_hotkeys").as_ref(),
                    t!("settings.global_hotkeys_hint").as_ref(),
                    hotkeys_toggle.into_any_element(),
                    cx,
                )
                .into_any_element(),
            )
            .when(global_hotkeys, |column| {
                column.children(HotkeyAction::ALL.map(|action| self.render_hotkey_row(action, cx)))
            });

        let shortcuts_card = settings_card(cx).child(hotkeys_block);

        v_flex()
            .w_full()
            .min_w_0()
            .gap_7()
            .child(section_group(
                t!("settings.section_window").as_ref(),
                None,
                window_card,
                cx,
            ))
            .child(section_group(
                t!("settings.section_shortcuts").as_ref(),
                None,
                shortcuts_card,
                cx,
            ))
            .into_any_element()
    }

    fn render_general_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.clone();
        let s = self.state.read(cx);
        let ui_scale = s.settings.ui_scale;
        let language = s.settings.language;
        let sidebar_right = s.settings.sidebar_right;
        let autoplay = s.settings.autoplay;

        let scale_row = segmented(cx).children(SCALES.iter().map(|&(v, label)| {
            let state = state.clone();
            let selected = (v - ui_scale).abs() < 0.01;
            choice_button(
                SharedString::from(format!("scale-{label}")),
                label,
                selected,
                cx,
            )
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_ui_scale(v, cx)))
        }));
        let language_row = segmented(cx).children(Language::ALL.iter().map(|&lang| {
            let state = state.clone();
            let selected = language == lang;
            choice_button(
                SharedString::from(format!("lang-{}", lang.key())),
                lang.label(),
                selected,
                cx,
            )
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_language(lang, cx)))
        }));
        let sidebar_row = segmented(cx).children(
            [
                (false, t!("settings.side_left")),
                (true, t!("settings.side_right")),
            ]
            .into_iter()
            .map(|(right, label)| {
                let state = state.clone();
                choice_button(
                    if right { "side-right" } else { "side-left" },
                    label,
                    sidebar_right == right,
                    cx,
                )
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.position_sidebar(right, cx)))
            }),
        );
        let autoplay_toggle = {
            let state = state.clone();
            settings_switch(
                "settings-autoplay",
                autoplay,
                t!("queue.autoplay").to_string(),
                move |enabled, _, cx| {
                    let enabled = *enabled;
                    state.update(cx, |s, cx| s.set_autoplay(enabled, cx))
                },
            )
        };

        let interface_card = rows_card(
            vec![
                settings_row(
                    t!("settings.language").as_ref(),
                    t!("settings.language_hint").as_ref(),
                    language_row.into_any_element(),
                    cx,
                )
                .into_any_element(),
                settings_row(
                    t!("settings.scale").as_ref(),
                    t!("settings.scale_hint").as_ref(),
                    scale_row.into_any_element(),
                    cx,
                )
                .into_any_element(),
                settings_row(
                    t!("settings.sidebar_position").as_ref(),
                    "",
                    sidebar_row.into_any_element(),
                    cx,
                )
                .into_any_element(),
            ],
            cx,
        );

        let playback_behavior_card = rows_card(
            vec![
                settings_row(
                    t!("queue.autoplay").as_ref(),
                    t!("settings.autoplay_hint").as_ref(),
                    autoplay_toggle.into_any_element(),
                    cx,
                )
                .into_any_element(),
            ],
            cx,
        );

        v_flex()
            .w_full()
            .min_w_0()
            .gap_7()
            .child(section_group(
                t!("settings.interface").as_ref(),
                None,
                interface_card,
                cx,
            ))
            .child(section_group(
                t!("settings.section_playback_behavior").as_ref(),
                None,
                playback_behavior_card,
                cx,
            ))
            .into_any_element()
    }
}

impl Focusable for SettingsWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(cx.theme().font_size);
        super::widgets::set_device_scale(window.scale_factor());

        let query = self.search.read(cx).value().trim().to_string();
        let searching = !query.is_empty();
        let content: AnyElement = if searching {
            self.render_search_results(&query, cx)
        } else {
            let section: AnyElement = match self.page {
                SettingsPage::General => self.render_general_section(cx),
                SettingsPage::Appearance => self.render_appearance_section(cx),
                SettingsPage::Playback => self.render_playback_section(cx),
                SettingsPage::Equalizer => self.render_peq_section(cx),
                SettingsPage::Sources => self.render_sources_section(cx),
                SettingsPage::Plugins => self.plugins.clone().into_any_element(),
                SettingsPage::Desktop => self.render_desktop_section(cx),
                SettingsPage::About => self.render_about_and_updates(cx),
            };
            v_flex()
                .w_full()
                .min_w_0()
                .gap_7()
                .child(self.render_page_header(self.page, cx))
                .child(section)
                .into_any_element()
        };
        let page_seq = self.page_seq;
        let page_dir = self.page_dir;
        let animated_content = div()
            .w_full()
            .min_w_0()
            .relative()
            .child(content)
            .with_animation(
                ("settings-page-enter", page_seq),
                Animation::new(motion::motion_duration(motion::duration::LIST))
                    .with_easing(motion::out_quint),
                move |el, t| {
                    if page_seq == 0 || motion::reduced_motion() {
                        return el;
                    }
                    let rem = 1.0 - t;
                    let offset_y = match page_dir {
                        1 => 14.0 * rem,
                        -1 => -14.0 * rem,
                        _ => 8.0 * rem,
                    };
                    el.top(sz(offset_y)).opacity(motion::lerp(0.12, 1.0, t))
                },
            );
        let scroll_id = if searching {
            SharedString::from("settings-scroll-search")
        } else {
            SharedString::from(format!("settings-scroll-{}", self.page.key()))
        };
        let sidebar = self.render_sidebar(cx);
        let header = self.render_header(cx);
        let theme = cx.theme();

        h_flex()
            .image_cache(self.image_cache.clone())
            .id("mono-settings-window")
            .key_context("SettingsWindow")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &CloseSettings, window, _| {
                window.remove_window();
            }))
            .on_action(cx.listener(|this, _: &FocusSettingsSearch, window, cx| {
                this.search.update(cx, |input, cx| input.focus(window, cx));
            }))
            // Clicking anywhere cancels a recording (a row's own click restarts it).
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| this.stop_recording(cx)))
            .on_key_up(cx.listener(|this, _, _, cx| this.resume_hotkeys_after_capture(cx)))
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                if this.recorder.action.is_some() {
                    this.recorder.held = event.modifiers;
                    cx.notify();
                } else if !event.modifiers.modified() {
                    this.resume_hotkeys_after_capture(cx);
                }
            }))
            .items_start()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.smooth_scroll.interceptor())
            .child(sidebar)
            .child(
                v_flex()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .min_h_0()
                    .child(header)
                    .child(
                        div()
                            .id(scroll_id)
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_y_scroll()
                            .child(
                                div().w_full().min_w_0().px_8().pt_6().pb_12().child(
                                    v_flex()
                                        .w_full()
                                        .min_w_0()
                                        .max_w(sz(760.))
                                        .mx_auto()
                                        .child(animated_content),
                                ),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{SettingsPage, matching_pages};

    #[test]
    fn search_finds_pages_by_title_and_keywords() {
        assert!(matching_pages("").is_empty());
        assert!(matching_pages("   ").is_empty());
        assert_eq!(matching_pages("asio"), vec![SettingsPage::Playback]);
        assert_eq!(matching_pages("equalizer"), vec![SettingsPage::Equalizer]);
        assert_eq!(matching_pages("keyboard"), vec![SettingsPage::Desktop]);
        assert_eq!(matching_pages("nightly"), vec![SettingsPage::About]);
        assert_eq!(matching_pages("插件"), vec![SettingsPage::Plugins]);
    }

    #[test]
    fn search_requires_every_term_and_supports_multiple_matches() {
        assert_eq!(
            matching_pages("local lossless"),
            vec![SettingsPage::Playback]
        );
        assert!(matching_pages("asio theme").is_empty());
        let ui = matching_pages("theme");
        assert!(ui.contains(&SettingsPage::Appearance));
        assert_eq!(matching_pages("no-such-setting-xyz"), Vec::new());
    }

    #[test]
    fn sources_and_plugins_are_not_resettable() {
        for page in SettingsPage::ALL {
            assert_eq!(
                page.resettable(),
                !matches!(page, SettingsPage::Sources | SettingsPage::Plugins),
                "unexpected reset availability for {}",
                page.key()
            );
        }
    }
}
