mod home;
mod login;
mod lyrics;
mod player_bar;
mod queue;
mod sidebar;
mod title_bar;
mod tracks;
pub mod widgets;

use gpui_kit::component::h_flex;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::component::{ActiveTheme, WindowExt};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::state::{AppEvent, AppState, Route};

actions!(
    mono,
    [
        TogglePlay,
        NextTrack,
        PrevTrack,
        ToggleLyrics,
        GoBack,
        FocusSearch
    ]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-p", TogglePlay, Some("MonoApp")),
        KeyBinding::new("ctrl-right", NextTrack, Some("MonoApp")),
        KeyBinding::new("ctrl-left", PrevTrack, Some("MonoApp")),
        KeyBinding::new("ctrl-l", ToggleLyrics, Some("MonoApp")),
        KeyBinding::new("alt-left", GoBack, Some("MonoApp")),
        KeyBinding::new("ctrl-f", FocusSearch, Some("MonoApp")),
    ]);
}

pub struct MonoApp {
    pub(crate) state: Entity<AppState>,
    focus: FocusHandle,
    search: Entity<InputState>,
    progress: Entity<SliderState>,
    volume: Entity<SliderState>,
    /// User is dragging the progress slider; don't overwrite it from playback.
    seeking: bool,
    home_scroll: ScrollHandle,
    track_list: tracks::TrackListState,
    lyrics: lyrics::LyricsScroll,
    queue_scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl MonoApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(AppState::new);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索音乐、歌手、歌单"));
        let progress = cx.new(|_| SliderState::new().min(0.).max(1.).step(0.001));
        let volume_value = state.read(cx).settings.volume;
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(1.)
                .step(0.01)
                .default_value(volume_value)
        });

        let subscriptions = vec![
            cx.observe_in(&state, window, |this, _, window, cx| {
                this.sync_progress(window, cx);
                cx.notify();
            }),
            cx.subscribe_in(
                &state,
                window,
                |this, _, event: &AppEvent, window, cx| match event {
                    AppEvent::Notify(msg) => {
                        window.push_notification(Notification::new().message(msg.clone()), cx);
                    }
                    AppEvent::Error(msg) => {
                        window.push_notification(Notification::error(msg.clone()), cx);
                    }
                    AppEvent::Navigated => {
                        this.home_scroll.set_offset(point(px(0.), px(0.)));
                        this.track_list.invalidate();
                    }
                },
            ),
            cx.subscribe_in(&search, window, |this, input, event: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let q = input.read(cx).value().trim().to_string();
                    if !q.is_empty() {
                        this.state
                            .update(cx, |s, cx| s.navigate(Route::Search(q), cx));
                    }
                }
            }),
            cx.subscribe(&progress, |this, _, event: &SliderEvent, cx| match event {
                SliderEvent::Change(_) => this.seeking = true,
                SliderEvent::Release(v) => {
                    this.seeking = false;
                    let ratio = v.end();
                    this.state.update(cx, |s, cx| {
                        let to = s.status.duration.mul_f32(ratio.clamp(0.0, 1.0));
                        s.seek(to, cx);
                    });
                }
            }),
            cx.subscribe(&volume, |this, _, event: &SliderEvent, cx| {
                let (SliderEvent::Change(v) | SliderEvent::Release(v)) = event;
                let v = v.end();
                this.state.update(cx, |s, cx| s.set_volume(v, cx));
            }),
        ];

        let this = Self {
            state,
            focus: cx.focus_handle(),
            search,
            progress,
            volume,
            seeking: false,
            home_scroll: ScrollHandle::new(),
            track_list: tracks::TrackListState::default(),
            lyrics: lyrics::LyricsScroll::default(),
            queue_scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        // Dev shortcut: `MONO_DEV_LOGIN=1` opens the QR login dialog on start.
        if std::env::var("MONO_DEV_LOGIN").is_ok_and(|v| v == "1") {
            cx.defer_in(window, |this, window, cx| this.open_login(window, cx));
        }
        this
    }

    fn sync_progress(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.seeking {
            return;
        }
        let s = &self.state.read(cx).status;
        let ratio = if s.duration.is_zero() {
            0.0
        } else {
            (s.position.as_secs_f32() / s.duration.as_secs_f32()).clamp(0.0, 1.0)
        };
        self.progress
            .update(cx, |p, cx| p.set_value(ratio, window, cx));
    }

    fn render_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let route = self.state.read(cx).route.clone();
        match route {
            Route::Home => self.render_home(window, cx),
            route => self.render_track_page(route, window, cx),
        }
    }
}

impl Focusable for MonoApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for MonoApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (show_lyrics, show_queue) = {
            let s = self.state.read(cx);
            (s.show_lyrics && s.current_track().is_some(), s.show_queue)
        };

        v_flex_full()
            .id("mono-app")
            .key_context("MonoApp")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &TogglePlay, _, cx| {
                this.state.update(cx, |s, cx| s.toggle_play(cx))
            }))
            .on_action(
                cx.listener(|this, _: &NextTrack, _, cx| this.state.update(cx, |s, cx| s.next(cx))),
            )
            .on_action(cx.listener(|this, _: &PrevTrack, _, cx| {
                this.state.update(cx, |s, cx| s.previous(cx))
            }))
            .on_action(cx.listener(|this, _: &ToggleLyrics, _, cx| {
                this.state.update(cx, |s, cx| {
                    s.show_lyrics = !s.show_lyrics;
                    cx.notify();
                })
            }))
            .on_action(
                cx.listener(|this, _: &GoBack, _, cx| this.state.update(cx, |s, cx| s.go_back(cx))),
            )
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.search.update(cx, |s, cx| s.focus(window, cx));
            }))
            .relative()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_title_bar(window, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.render_sidebar(window, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(self.render_content(window, cx)),
                    ),
            )
            .child(self.render_player_bar(window, cx))
            .when(show_queue, |this| this.child(self.render_queue(window, cx)))
            .when(show_lyrics, |this| {
                this.child(self.render_lyrics(window, cx))
            })
    }
}

fn v_flex_full() -> Div {
    div().flex().flex_col().size_full()
}
