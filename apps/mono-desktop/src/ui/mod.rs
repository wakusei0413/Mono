mod collection;
mod comments;
mod home;
mod login;
mod lyrics;
mod player_bar;
mod queue;
mod search;
mod settings;
mod sidebar;
mod title_bar;
mod tracks;
pub mod widgets;

#[allow(unused_imports)]
use self::widgets::sz;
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
        CloseOverlay,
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
        KeyBinding::new("escape", CloseOverlay, Some("MonoApp")),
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
    comment_input: Entity<InputState>,
    progress: Entity<SliderState>,
    volume: Entity<SliderState>,
    /// User is dragging the progress slider; don't overwrite it from playback.
    seeking: bool,
    home_scroll: ScrollHandle,
    track_list: tracks::TrackListState,
    search_list: search::SearchListState,
    lyrics: lyrics::LyricsScroll,
    /// Lyrics page slide / cover transition in progress.
    lyrics_anim: Option<lyrics::LyricsAnim>,
    /// Whether the lyrics page was shown on the previous frame.
    lyrics_shown: bool,
    bar_cover_bounds: lyrics::BarCoverCell,
    /// Visible fraction of the lyrics page this frame (drives the player bar's
    /// immersive styling).
    lyrics_progress: f32,
    lyrics_cover_bounds: lyrics::BoundsCell,
    queue_scroll: ScrollHandle,
    comments_scroll: ScrollHandle,
    /// Queue drawer slide in progress, and whether it was open last frame.
    queue_anim: Option<lyrics::LyricsAnim>,
    queue_shown: bool,
    /// System media controls (SMTC on Windows); `None` if unavailable.
    media: Option<crate::media::MediaKeys>,
    _media_poll: Task<()>,
    /// Bounded cover-art cache shared by every `img()` in the window.
    image_cache: Entity<crate::image_cache::LruImageCache>,
    smooth_scroll: crate::smooth_scroll::SmoothScroll,
    _subscriptions: Vec<Subscription>,
}

impl MonoApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = cx.new(AppState::new);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索音乐、歌手、歌单"));
        let comment_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("说点什么…（回车发布）"));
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
                        this.home_scroll.set_offset(point(sz(0.), sz(0.)));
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
            cx.subscribe_in(
                &comment_input,
                window,
                |this, input, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.submit_comment(input.clone(), window, cx);
                    }
                },
            ),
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

        // Media keys / SMTC: poll button events and publish now-playing info.
        let media_poll = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(120))
                    .await;
                if this
                    .update_in(cx, |this, window, cx| this.pump_media(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });

        let this = Self {
            state,
            focus: cx.focus_handle(),
            search,
            comment_input,
            progress,
            volume,
            seeking: false,
            home_scroll: ScrollHandle::new(),
            track_list: tracks::TrackListState::default(),
            search_list: search::SearchListState::default(),
            lyrics: lyrics::LyricsScroll::default(),
            lyrics_anim: None,
            lyrics_shown: false,
            bar_cover_bounds: Default::default(),
            lyrics_progress: 0.,
            lyrics_cover_bounds: Default::default(),
            queue_scroll: ScrollHandle::new(),
            comments_scroll: ScrollHandle::new(),
            queue_anim: None,
            queue_shown: false,
            media: crate::media::MediaKeys::new(window),
            _media_poll: media_poll,
            image_cache: crate::image_cache::LruImageCache::new(cx),
            smooth_scroll: Default::default(),
            _subscriptions: subscriptions,
        };
        // Dev shortcut: `MONO_DEV_LOGIN=1` opens the QR login dialog on start.
        if std::env::var("MONO_DEV_LOGIN").is_ok_and(|v| v == "1") {
            cx.defer_in(window, |this, window, cx| {
                let primary = this.state.read(cx).primary();
                this.open_login(primary, window, cx)
            });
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

    fn pump_media(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::media::SeekDirection;
        use souvlaki::MediaControlEvent as E;
        let Some(media) = self.media.as_mut() else {
            return;
        };
        for event in media.drain() {
            self.state.update(cx, |s, cx| match event {
                E::Play => s.play(cx),
                E::Pause | E::Stop => s.pause(cx),
                E::Toggle => s.toggle_play(cx),
                E::Next => s.next(cx),
                E::Previous => s.previous(cx),
                E::SetPosition(p) => s.seek(p.0, cx),
                E::Seek(dir) | E::SeekBy(dir, _) => {
                    let step = match event {
                        E::SeekBy(_, d) => d,
                        _ => std::time::Duration::from_secs(10),
                    };
                    let pos = s.status.position;
                    let to = match dir {
                        SeekDirection::Forward => pos + step,
                        SeekDirection::Backward => pos.saturating_sub(step),
                    };
                    s.seek(to.min(s.status.duration), cx);
                }
                E::Raise => window.activate_window(),
                _ => {}
            });
        }
        let s = self.state.read(cx);
        let track = s.current_track().cloned();
        let status = s.status.clone();
        if let Some(media) = self.media.as_mut() {
            media.sync(track.as_ref(), &status);
        }
    }

    fn render_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let route = self.state.read(cx).route.clone();
        match route {
            Route::Home => self.render_home(window, cx),
            Route::Settings => self.render_settings(window, cx),
            Route::Search(keyword) => self.render_search(keyword, window, cx),
            Route::SavedAlbums(p) | Route::FollowedArtists(p) => {
                let albums = matches!(route_for_collection(&self.state, cx), Some(true));
                self.render_collection(p, albums, window, cx)
            }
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
        let (show_lyrics, show_queue, current_ix) = {
            let s = self.state.read(cx);
            (
                s.show_lyrics && s.current_track().is_some(),
                s.show_queue,
                s.queue.current_index(),
            )
        };

        // Queue drawer slide.
        if show_queue != self.queue_shown {
            self.queue_shown = show_queue;
            self.queue_anim = Some(lyrics::LyricsAnim::drawer(show_queue));
            if show_queue && let Some(ix) = current_ix {
                self.queue_scroll.scroll_to_item(ix);
            }
        }
        let queue_progress = match &self.queue_anim {
            Some(anim) => {
                let (p, done) = anim.progress();
                if done {
                    self.queue_anim = None;
                } else {
                    window.request_animation_frame();
                }
                p
            }
            None => f32::from(u8::from(show_queue)),
        };
        let queue_mounted = show_queue || self.queue_anim.is_some();

        // UI scale: rem-based sizes (text, components) follow the rem size.
        window.set_rem_size(sz(16.));
        widgets::set_device_scale(window.scale_factor());

        // Lyrics page transition: start one whenever visibility flips.
        if show_lyrics != self.lyrics_shown {
            self.lyrics_shown = show_lyrics;
            self.lyrics_anim = Some(lyrics::LyricsAnim::new(show_lyrics));
        }
        let lyrics_progress = match &self.lyrics_anim {
            Some(anim) => {
                let (p, done) = anim.progress();
                if done {
                    self.lyrics_anim = None;
                } else {
                    window.request_animation_frame();
                }
                p
            }
            None => f32::from(u8::from(show_lyrics)),
        };
        let lyrics_mounted = show_lyrics || self.lyrics_anim.is_some();
        let flight = self
            .lyrics_anim
            .as_ref()
            .and_then(|_| self.render_cover_flight(lyrics_progress, window, cx));
        self.lyrics_progress = lyrics_progress;

        v_flex_full()
            .image_cache(self.image_cache.clone())
            .id("mono-app")
            .key_context("MonoApp")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &CloseOverlay, _, cx| {
                this.state.update(cx, |s, cx| s.close_overlay(cx))
            }))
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
            .child(self.smooth_scroll.interceptor())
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
            // The lyrics page sits *under* the player bar, which turns
            // transparent and blends into it.
            .when(lyrics_mounted, |this| {
                this.child(self.render_lyrics(lyrics_progress, window, cx))
            })
            .child(self.render_player_bar(window, cx))
            .when(queue_mounted, |this| {
                this.child(self.render_queue(queue_progress, show_lyrics, cx))
            })
            .children(flight)
    }
}

/// `Some(true)` on the saved-albums page, `Some(false)` on followed artists.
fn route_for_collection(state: &Entity<AppState>, cx: &App) -> Option<bool> {
    match state.read(cx).route {
        Route::SavedAlbums(_) => Some(true),
        Route::FollowedArtists(_) => Some(false),
        _ => None,
    }
}

fn v_flex_full() -> Div {
    div().flex().flex_col().size_full()
}
