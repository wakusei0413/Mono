//! Settings and music-source (account + local folder) management page.

use gpui_kit::component::avatar::Avatar;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme, Disableable as _, Icon, Selectable as _, Sizable as _, StyledExt as _,
    WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mono_core::{ProviderId, Quality};

use super::MonoApp;
use super::widgets::{lucide, sz, thumb};

const SCALES: [(f32, &str); 5] = [
    (0.9, "90%"),
    (1.0, "100%"),
    (1.125, "112%"),
    (1.25, "125%"),
    (1.375, "137%"),
];

fn section(title: &str, hint: Option<&str>, cx: &App) -> Div {
    v_flex()
        .gap_1()
        .mt_8()
        .mb_3()
        .child(div().text_lg().font_bold().child(title.to_string()))
        .when_some(hint, |d, h| {
            d.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(h.to_string()),
            )
        })
}

fn card(cx: &App) -> Div {
    h_flex()
        .w_full()
        .px_5()
        .py_4()
        .gap_4()
        .items_center()
        .rounded(cx.theme().radius_lg)
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().background)
}

fn badge(id: ProviderId) -> impl IntoElement {
    let icon = match id {
        ProviderId::NetEase => Icon::empty().path("brands/neteasecloudmusic.svg"),
        ProviderId::QqMusic => Icon::empty().path("brands/qqmusic.svg"),
        ProviderId::Spotify => Icon::empty().path("brands/spotify.svg"),
        ProviderId::AppleMusic => Icon::empty().path("brands/applemusic.svg"),
        ProviderId::Bilibili => Icon::empty().path("brands/bilibili.svg"),
        ProviderId::Local => lucide("hard-drive"),
    };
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

impl MonoApp {
    /// Open the native OS directory picker to add local music folders.
    pub(super) fn pick_local_folders(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("选择本地音乐文件夹".into()),
        });
        let state = self.state.clone();
        cx.spawn(async move |_, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                state.update(cx, |s, cx| s.add_local_folders(paths, cx));
            }
        })
        .detach();
    }

    pub(super) fn open_create_local_playlist(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.clone();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("输入本地歌单名称"));
        let input_ok = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let state = state.clone();
            let input_ok = input_ok.clone();
            dialog.title("新建本地歌单").w(sz(380.)).child(
                v_flex().gap_4().pt_2().child(Input::new(&input)).child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("create-pl-cancel")
                                .label("取消")
                                .outline()
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("create-pl-ok")
                                .label("创建")
                                .primary()
                                .on_click(move |_, window, cx| {
                                    let name = input_ok.read(cx).value().to_string();
                                    let ok = state.update(cx, |s, cx| {
                                        s.create_local_playlist(name, cx).is_ok()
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
            let mut st = InputState::new(window, cx).placeholder("输入新歌单名称");
            st.set_value(current_name, window, cx);
            st
        });
        let input_ok = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let state = state.clone();
            let input_ok = input_ok.clone();
            let id = id.clone();
            dialog.title("重命名本地歌单").w(sz(380.)).child(
                v_flex().gap_4().pt_2().child(Input::new(&input)).child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("rename-pl-cancel")
                                .label("取消")
                                .outline()
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("rename-pl-ok")
                                .label("保存")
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

    pub(super) fn render_settings(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.clone();
        let s = self.state.read(cx);
        let primary = s.primary();
        let available = s.available_providers();
        let quality = s.settings.quality;
        let ui_scale = s.settings.ui_scale;
        let local_folders = s.local_folders.clone();
        let local_count = s.local_track_count;
        let local_scanning = s.local_scanning;
        let local_enriching = s.local_enriching;
        let muted = cx.theme().muted_foreground;

        // ---- Music sources (implemented providers first, coming-soon below)
        let mut sources = v_flex().gap_3();
        let mut ordered_providers: Vec<ProviderId> = ProviderId::ALL.to_vec();
        ordered_providers.sort_by_key(|id| !available.contains(id));
        for id in ordered_providers {
            let implemented = available.contains(&id);
            let caps = s.provider_caps(id);

            // Local music gets a dedicated folder-management card.
            if id == ProviderId::Local && implemented {
                let status_text = if local_scanning {
                    "正在扫描文件夹…".to_string()
                } else if local_enriching {
                    format!("{local_count} 首歌曲 · 正在联网补全封面与歌词…")
                } else if local_folders.is_empty() {
                    "尚未添加文件夹".to_string()
                } else {
                    format!("{} 个文件夹 · 共 {local_count} 首歌曲", local_folders.len())
                };

                let folder_rows = v_flex().gap_2().children(local_folders.iter().map(|path| {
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
                        .bg(cx.theme().secondary)
                        .child(lucide("folder").small().text_color(muted))
                        .child(div().flex_1().min_w_0().text_sm().truncate().child(label))
                        .child(
                            Button::new(SharedString::from(format!("rm-dir-{}", path.display())))
                                .icon(lucide("trash"))
                                .ghost()
                                .xsmall()
                                .tooltip("移除文件夹")
                                .on_click(move |_, _, cx| {
                                    let p = p_remove.clone();
                                    state.update(cx, |s, cx| s.remove_local_folder(p, cx));
                                }),
                        )
                }));

                let state_scan = state.clone();
                sources = sources.child(
                    v_flex()
                        .w_full()
                        .px_5()
                        .py_4()
                        .gap_4()
                        .rounded(cx.theme().radius_lg)
                        .border_1()
                        .border_color(cx.theme().border)
                        .bg(cx.theme().background)
                        .child(
                            h_flex()
                                .w_full()
                                .gap_4()
                                .items_center()
                                .child(badge(id))
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_1()
                                        .child(div().font_semibold().child(id.name()))
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(muted)
                                                .truncate()
                                                .child(status_text),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            Button::new("local-rescan")
                                                .icon(lucide("refresh-cw"))
                                                .label("重新扫描")
                                                .outline()
                                                .disabled(local_scanning || local_folders.is_empty())
                                                .on_click(move |_, _, cx| {
                                                    state_scan.update(cx, |s, cx| {
                                                        s.rescan_local(cx)
                                                    });
                                                }),
                                        )
                                        .child(
                                            Button::new("local-add-folder")
                                                .icon(lucide("folder-plus"))
                                                .label("添加文件夹")
                                                .primary()
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.pick_local_folders(window, cx)
                                                })),
                                        ),
                                ),
                        )
                        .when(!local_folders.is_empty(), |d| d.child(folder_rows))
                        .when(local_folders.is_empty(), |d| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child("支持 MP3 / FLAC / WAV / OGG / M4A / AAC / ALAC / OPUS 及 CUE 分轨；缺失封面或歌词时自动联网匹配并缓存在本机，不改动原文件。"),
                            )
                        }),
                );
                continue;
            }

            let account = s.account(id);
            let user = account.and_then(|a| a.user.clone());
            let restoring = account.is_some_and(|a| a.restoring);

            let status: AnyElement = if !implemented {
                Tag::secondary().child("即将支持").into_any_element()
            } else if let Some(u) = &user {
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Avatar::new()
                            .small()
                            .name(u.nickname.clone())
                            .when_some(u.avatar_url.clone(), |a, url| a.src(thumb(&url, 28.))),
                    )
                    .child(div().text_sm().child(u.nickname.clone()))
                    .child(Tag::success().small().child("已连接"))
                    .into_any_element()
            } else if restoring {
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("正在恢复登录…")
                    .into_any_element()
            } else {
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("未登录")
                    .into_any_element()
            };

            let mut actions = h_flex().gap_2().items_center();
            if implemented {
                if caps.has(mono_core::Capability::Home) {
                    if id == primary {
                        actions = actions.child(Tag::primary().outline().small().child("首页来源"));
                    } else {
                        let state = state.clone();
                        actions = actions.child(
                            Button::new(SharedString::from(format!("primary-{}", id.key())))
                                .label("设为首页来源")
                                .outline()
                                .on_click(move |_, _, cx| {
                                    state.update(cx, |s, cx| s.set_primary(id, cx))
                                }),
                        );
                    }
                }
                if user.is_some() {
                    let state = state.clone();
                    actions = actions.child(
                        Button::new(SharedString::from(format!("logout-{}", id.key())))
                            .label("退出登录")
                            .outline()
                            .on_click(move |_, window, cx| {
                                let state = state.clone();
                                window.open_alert_dialog(cx, move |alert, _, _| {
                                    let state = state.clone();
                                    alert
                                        .title(format!("退出{}？", id.name()))
                                        .description(
                                            "将清除本机保存的登录状态，歌单与红心不会受影响。",
                                        )
                                        .confirm()
                                        .ok_text("退出登录")
                                        .ok_variant(ButtonVariant::Danger)
                                        .on_ok(move |_, _, cx| {
                                            state.update(cx, |s, cx| s.logout(id, cx));
                                            true
                                        })
                                });
                            }),
                    );
                } else if !restoring {
                    actions = actions.child(
                        Button::new(SharedString::from(format!("login-{}", id.key())))
                            .primary()
                            .label("扫码登录")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_login(id, window, cx)
                            })),
                    );
                }
            }

            sources = sources.child(
                card(cx)
                    .when(!implemented, |c| c.opacity(0.6))
                    .child(badge(id))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(div().font_semibold().child(id.name()))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(muted)
                                    .truncate()
                                    .child(id.description()),
                            ),
                    )
                    .child(status)
                    .child(actions),
            );
        }

        // ---- Playback
        let quality_row = h_flex().gap_2().children(Quality::ALL.iter().map(|&q| {
            let state = state.clone();
            Button::new(SharedString::from(format!("q-{}", q.label())))
                .label(q.label())
                .selected(q == quality)
                .when(q == quality, |b| b.primary())
                .when(q != quality, |b| b.outline())
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_quality(q, cx)))
        }));

        // ---- Interface
        let scale_row = h_flex().gap_2().children(SCALES.iter().map(|&(v, label)| {
            let state = state.clone();
            let selected = (v - ui_scale).abs() < 0.01;
            Button::new(SharedString::from(format!("scale-{label}")))
                .label(label)
                .selected(selected)
                .when(selected, |b| b.primary())
                .when(!selected, |b| b.outline())
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_ui_scale(v, cx)))
        }));
        let theme_path = crate::theme::theme_path();
        let data_dir = mono_core::storage::data_dir();

        let row = |label: &str, hint: &str, control: AnyElement| {
            card(cx)
                .child(
                    v_flex()
                        .flex_1()
                        .gap_1()
                        .child(div().font_semibold().child(label.to_string()))
                        .child(div().text_sm().text_color(muted).child(hint.to_string())),
                )
                .child(control)
        };

        let body = v_flex()
            .w_full()
            .max_w(sz(880.))
            .child(div().text_3xl().font_bold().child("设置与音源"))
            .child(section(
                "音乐平台",
                Some("Mono 把多个平台的音乐聚合在一处。登录后即可在侧边栏浏览该平台的歌单与推荐，也可以直接添加本地音乐文件夹。"),
                cx,
            ))
            .child(sources)
            .child(section("播放", None, cx))
            .child(row(
                "音质",
                "切换后立即生效；无损 / Hi-Res 需要对应平台的会员",
                quality_row.into_any_element(),
            ))
            .child(section("界面", None, cx))
            .child(
                v_flex()
                    .gap_3()
                    .child(row(
                        "界面大小",
                        "放大或缩小整个界面",
                        scale_row.into_any_element(),
                    ))
                    .child(row(
                        "配色与动效",
                        &format!("编辑 theme.toml，保存后立即生效：{}", theme_path.display()),
                        Button::new("open-theme")
                            .label("打开 theme.toml")
                            .outline()
                            .on_click(move |_, _, cx| cx.open_with_system(&theme_path))
                            .into_any_element(),
                    )),
            )
            .child(section("关于", None, cx))
            .child(row(
                &format!("Mono {}", env!("CARGO_PKG_VERSION")),
                &format!("本地数据：{}", data_dir.display()),
                Button::new("open-data")
                    .label("打开数据目录")
                    .outline()
                    .on_click(move |_, _, cx| cx.open_with_system(&data_dir))
                    .into_any_element(),
            ));

        div()
            .id("settings-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(div().px_8().pt_6().pb_16().child(body))
            .into_any_element()
    }
}
