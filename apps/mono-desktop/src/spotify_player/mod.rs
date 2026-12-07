//! Spotify playback through Spotify's official Embed player.
//!
//! [`SpotifyPlayer`] is a [`PlaybackBackend`] next to Mono's rodio engine. It
//! hosts the Embed iFrame API (`player.html`) in a hidden WebView2 and drives
//! it with `load / play / pause / seek`; Spotify streams and decrypts the
//! audio itself, so free accounts play full tracks under Spotify's own rules.
//!
//! Lessons from the spike (`examples/spotify_spike`) baked in here:
//! - The *window* is hidden but the WebView stays "visible": an invisible
//!   WebView is throttled and its audio silently stops.
//! - `--disable-gpu` saves ~90 MB and audio doesn't need it.
//! - The iFrame API script occasionally fails to load; `player.html` retries.
//! - One WebView2 profile can only be used by one environment, so there is a
//!   single host thread; it is torn down after a few idle minutes and rebuilt
//!   on the next play, resuming where it was.
//!
//! The session cookies come from the Spotify provider and are written into the
//! WebView's cookie store on start, so the provider's login is the only
//! source of truth.

use std::sync::Arc;
use std::time::{Duration, Instant};

use mono_audio::{BackendKind, LoadRequest, PlaybackBackend, PlaybackEvent, PlaybackState, Status};
use parking_lot::Mutex;
use rust_i18n::t;
use serde_json::{Value, json};

/// Tear the WebView down after this long without playing
/// (`MONO_DEV_SPOTIFY_IDLE=<secs>` shortens it for testing).
fn idle_teardown() -> Duration {
    std::env::var("MONO_DEV_SPOTIFY_IDLE")
        .ok()
        .and_then(|v| v.parse().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(5 * 60))
}
/// After a play/pause command, ignore contrary page updates for this long.
const HOLD: Duration = Duration::from_millis(1500);
/// How long a seek target stays on screen while the embed gets there.
const SEEK_HOLD: Duration = Duration::from_secs(5);
/// A seek counts as landed once the page reports a position this close.
const SEEK_LANDED_MS: u64 = 1500;
/// Within this distance the shown clock is slewed towards the page's
/// position instead of jumping (beyond it, it snaps).
const SLEW_RANGE_MS: i64 = 1500;

pub type CookieSource = Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>;

#[derive(Default)]
struct Shared {
    generation: u64,
    state: PlaybackState,
    /// Last known position, and when it was observed while playing.
    pos_ms: u64,
    pos_at: Option<Instant>,
    /// Speed of the shown clock relative to real time (slewing, see `observe`).
    rate: f64,
    /// The shown clock only runs once the page's position is seen moving
    /// (after a load or resume the embed reports "playing" before audio does).
    clock_running: bool,
    /// Last position reported while the clock was stopped.
    page_pos: Option<u64>,
    dur_ms: u64,
    started: bool,
    events: Vec<PlaybackEvent>,
    volume: f32,
    /// JSON commands waiting for the page.
    pending: Vec<Value>,
    /// The track of `generation`, to rebuild the player after a teardown.
    current: Option<(String, u64)>,
    /// Host window (`HWND` as integer), 0 while the host isn't running.
    hwnd: isize,
    alive: bool,
    page_ready: bool,
    hold_state_until: Option<Instant>,
    /// A seek / resume target shown (frozen) until the page reports it.
    hold_pos: Option<(Instant, u64)>,
    idle_since: Option<Instant>,
}

impl Shared {
    fn position(&self) -> u64 {
        if self.hold_pos.is_some() {
            return self.pos_ms;
        }
        let running = self.state == PlaybackState::Playing && self.clock_running;
        let p = match (running, self.pos_at) {
            (true, Some(at)) => {
                self.pos_ms + (at.elapsed().as_secs_f64() * 1000.0 * self.rate) as u64
            }
            _ => self.pos_ms,
        };
        if self.dur_ms > 0 {
            p.min(self.dur_ms)
        } else {
            p
        }
    }

    fn set_state(&mut self, s: PlaybackState) {
        let playing = matches!(s, PlaybackState::Playing | PlaybackState::Loading);
        if playing {
            self.idle_since = None;
        } else if self.idle_since.is_none() {
            self.idle_since = Some(Instant::now());
        }
        self.state = s;
    }

    /// Take a position reported by the page without making the bar jitter.
    ///
    /// Reports arrive every ~250 ms with some jitter, so taking each one as is
    /// makes the bar and the time label twitch. While playing, the shown clock
    /// keeps running and is sped up or slowed down (at most 25 %) until it
    /// meets the page; it only jumps when it is far off. After a load, resume
    /// or seek the clock waits until the page's position starts moving.
    fn observe(&mut self, pos: u64, paused: bool, now: Instant) {
        let shown = self.position();
        let diff = pos as i64 - shown as i64;
        log::trace!("spotify position: page {pos} shown {shown} paused {paused}");
        if !self.clock_running {
            if !paused && self.page_pos.is_some_and(|p| p != pos) {
                self.clock_running = true;
                self.page_pos = None;
            } else {
                self.page_pos = Some(pos);
            }
            // Don't step back to a slightly late report (e.g. right after pausing).
            let keep = shown > pos && shown - pos <= SLEW_RANGE_MS as u64;
            self.anchor(if keep { shown } else { pos }, Some(now));
            return;
        }
        if self.state == PlaybackState::Playing && !paused && diff.abs() <= SLEW_RANGE_MS {
            self.pos_ms = shown;
            self.rate = 1.0 + (diff as f64 / 2000.0).clamp(-0.25, 0.25);
        } else {
            self.pos_ms = pos;
            self.rate = 1.0;
        }
        self.pos_at = Some(now);
    }

    /// Show `ms` from now on, at normal speed.
    fn anchor(&mut self, ms: u64, at: Option<Instant>) {
        self.pos_ms = ms;
        self.pos_at = at;
        self.rate = 1.0;
    }

    /// Stop the shown clock until the page's position moves again.
    fn wait_for_clock(&mut self) {
        self.clock_running = false;
        self.page_pos = None;
    }

    /// Freeze the interpolated position (before pausing / seeking).
    fn freeze(&mut self) {
        self.anchor(self.position(), Some(Instant::now()));
    }

    fn fail(&mut self, msg: String) {
        let generation = self.generation;
        self.events.push(PlaybackEvent::Failed {
            generation,
            error: msg.clone(),
            expired: false,
        });
        self.set_state(PlaybackState::Error(msg));
    }
}

pub struct SpotifyPlayer {
    shared: Arc<Mutex<Shared>>,
    cookies: CookieSource,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl SpotifyPlayer {
    pub fn new(cookies: CookieSource) -> Self {
        Self {
            shared: Arc::new(Mutex::new(Shared {
                volume: 1.0,
                rate: 1.0,
                ..Default::default()
            })),
            cookies,
            thread: Mutex::new(None),
        }
    }

    /// Drop the WebView (e.g. after signing in or out, so the next play picks
    /// up the new session).
    pub fn reset(&self) {
        let mut s = self.shared.lock();
        s.pending.clear();
        s.current = None;
        s.set_state(PlaybackState::Idle);
        host::close(&s);
    }

    /// Tear down the hidden WebView2 host and wait briefly for its thread to
    /// exit (used when quitting or restarting for an update so no file handles
    /// stay locked).
    pub fn shutdown(&self) {
        self.reset();
        if let Some(handle) = self.thread.lock().take() {
            let _ = handle.join();
        }
    }

    fn send(&self, cmd: Value) {
        let mut s = self.shared.lock();
        s.pending.push(cmd);
        host::wake(&s);
    }

    fn load_cmd(s: &Shared, uri: &str, start_ms: u64, autoplay: bool) -> Value {
        json!({
            "op": "load", "gen": s.generation, "uri": uri,
            "start": start_ms as f64 / 1000.0, "autoplay": autoplay, "expectMs": s.dur_ms,
        })
    }

    /// Start the host thread if it isn't running. Returns whether it was
    /// (re)started, in which case the current track must be loaded again.
    fn ensure_host(&self) -> bool {
        {
            let mut s = self.shared.lock();
            if s.alive {
                return false;
            }
            s.alive = true;
            s.page_ready = false;
        }
        // A previous host may still be shutting down; it owns the profile.
        if let Some(old) = self.thread.lock().take() {
            let _ = old.join();
        }
        let shared = self.shared.clone();
        let cookies = (self.cookies)();
        let handle = std::thread::Builder::new()
            .name("mono-spotify-player".into())
            .spawn(move || host::run(shared, cookies))
            .expect("spawn spotify player thread");
        *self.thread.lock() = Some(handle);
        true
    }
}

impl PlaybackBackend for SpotifyPlayer {
    fn kind(&self) -> BackendKind {
        BackendKind::Spotify
    }

    fn load(&self, req: LoadRequest) -> u64 {
        let generation = {
            let mut s = self.shared.lock();
            s.generation += 1;
            s.pending.clear();
            s.events.clear();
            s.started = false;
            s.dur_ms = req.duration.as_millis() as u64;
            s.anchor(req.start_at.as_millis() as u64, None);
            s.wait_for_clock();
            s.hold_state_until = None;
            // Keep a resume position on screen while the player starts up.
            s.hold_pos = (!req.start_at.is_zero()).then(|| {
                (
                    Instant::now() + Duration::from_secs(8),
                    req.start_at.as_millis() as u64,
                )
            });
            s.current = Some((req.url.clone(), s.dur_ms));
            s.set_state(if req.autoplay {
                PlaybackState::Loading
            } else {
                PlaybackState::Paused
            });
            let v = s.volume;
            s.pending.push(json!({ "op": "volume", "v": v }));
            let cmd = Self::load_cmd(&s, &req.url, s.pos_ms, req.autoplay);
            s.pending.push(cmd);
            s.generation
        };
        self.ensure_host();
        host::wake(&self.shared.lock());
        generation
    }

    fn play(&self) {
        if self.ensure_host() {
            // Rebuilt after an idle teardown: load the track again where it was.
            let mut s = self.shared.lock();
            if let Some((uri, _)) = s.current.clone() {
                let v = s.volume;
                s.pending.push(json!({ "op": "volume", "v": v }));
                let cmd = Self::load_cmd(&s, &uri, s.pos_ms, true);
                s.pending.push(cmd);
                s.hold_pos = Some((Instant::now() + Duration::from_secs(8), s.pos_ms));
                s.wait_for_clock();
                s.started = false;
                s.set_state(PlaybackState::Loading);
                host::wake(&s);
            }
            return;
        }
        {
            let mut s = self.shared.lock();
            if s.started {
                s.freeze();
                s.wait_for_clock();
                s.set_state(PlaybackState::Playing);
                s.hold_state_until = Some(Instant::now() + HOLD);
            } else {
                s.set_state(PlaybackState::Loading);
            }
        }
        self.send(json!({ "op": "play" }));
    }

    fn pause(&self) {
        {
            let mut s = self.shared.lock();
            s.freeze();
            s.set_state(PlaybackState::Paused);
            s.hold_state_until = Some(Instant::now() + HOLD);
        }
        self.send(json!({ "op": "pause" }));
    }

    fn seek(&self, to: Duration) {
        let ms = to.as_millis() as u64;
        {
            let mut s = self.shared.lock();
            s.anchor(ms, Some(Instant::now()));
            s.hold_pos = Some((Instant::now() + SEEK_HOLD, ms));
        }
        self.send(json!({ "op": "seek", "sec": ms as f64 / 1000.0 }));
    }

    fn set_volume(&self, v: f32) {
        // Same perceptual curve as the rodio engine.
        let v = v.clamp(0.0, 1.0);
        let v = v * v;
        self.shared.lock().volume = v;
        self.send(json!({ "op": "volume", "v": v }));
    }

    fn stop(&self) {
        {
            let mut s = self.shared.lock();
            s.pending.clear();
            s.current = None;
            s.freeze();
            s.set_state(PlaybackState::Idle);
        }
        self.send(json!({ "op": "stop" }));
    }

    fn status(&self) -> Status {
        let s = self.shared.lock();
        Status {
            state: s.state.clone(),
            position: Duration::from_millis(s.position()),
            duration: Duration::from_millis(s.dur_ms),
            buffered: 1.0,
            generation: s.generation,
            output_device: None,
            signal_path: Default::default(),
        }
    }

    fn drain_events(&self) -> Vec<PlaybackEvent> {
        std::mem::take(&mut self.shared.lock().events)
    }

    fn shutdown(&self) {
        SpotifyPlayer::shutdown(self);
    }
}

/// Applies an event posted by `player.html`.
fn on_page_event(shared: &Mutex<Shared>, ev: &Value) -> bool {
    log::trace!("spotify page event: {ev}");
    let mut s = shared.lock();
    let gen_ok = ev["gen"].as_u64() == Some(s.generation);
    match ev["ev"].as_str().unwrap_or_default() {
        "ready" => {
            s.page_ready = true;
            return true;
        }
        "update" if gen_ok => {
            let now = Instant::now();
            if let Some(d) = ev["dur"].as_u64().filter(|d| *d > 0) {
                s.dur_ms = d;
            }
            let pos = ev["pos"].as_u64().unwrap_or(0);
            let paused = ev["paused"].as_bool().unwrap_or(true);
            let seeking = s.hold_pos.is_some_and(|(until, target)| {
                now < until && pos.abs_diff(target) > SEEK_LANDED_MS
            });
            if !seeking {
                if s.hold_pos.take().is_some() {
                    // Landed (or gave up): continue from what the page reports.
                    s.anchor(pos, Some(now));
                    s.wait_for_clock();
                    s.page_pos = Some(pos);
                } else {
                    s.observe(pos, paused, now);
                }
            }
            let holding = s.hold_state_until.is_some_and(|t| now < t);
            if s.started
                && !holding
                && !matches!(s.state, PlaybackState::Ended | PlaybackState::Error(_))
            {
                s.set_state(if paused {
                    PlaybackState::Paused
                } else {
                    PlaybackState::Playing
                });
            }
        }
        "started" if gen_ok => {
            s.started = true;
            if !matches!(s.state, PlaybackState::Paused) || s.hold_state_until.is_none() {
                s.pos_at = Some(Instant::now());
                s.set_state(PlaybackState::Playing);
            }
        }
        "ended" if gen_ok => {
            let g = s.generation;
            let d = s.dur_ms;
            s.anchor(d, None);
            s.events.push(PlaybackEvent::Ended(g));
            s.set_state(PlaybackState::Ended);
        }
        "error" if gen_ok => {
            let msg = ev["msg"]
                .as_str()
                .unwrap_or(t!("spotify.play_failed").as_ref())
                .to_string();
            log::warn!("spotify player: {msg}");
            s.fail(msg);
        }
        "fatal" => {
            let msg = ev["msg"]
                .as_str()
                .unwrap_or(t!("spotify.player_error").as_ref())
                .to_string();
            log::warn!("spotify player: {msg}");
            s.fail(msg);
            host::close(&s);
        }
        "log" => log::debug!("spotify page: {}", ev["msg"]),
        _ => {}
    }
    false
}

#[cfg(windows)]
mod host {
    use rust_i18n::t;
    use std::cell::RefCell;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Instant;

    use parking_lot::Mutex;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE, COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW,
        CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2_2, ICoreWebView2_3,
        ICoreWebView2_8, ICoreWebView2Controller, ICoreWebView2CookieList,
        ICoreWebView2Environment, ICoreWebView2EnvironmentOptions,
    };
    use webview2_com::{
        AddScriptToExecuteOnDocumentCreatedCompletedHandler, CoreWebView2EnvironmentOptions,
        CreateCoreWebView2ControllerCompletedHandler,
        CreateCoreWebView2EnvironmentCompletedHandler, ExecuteScriptCompletedHandler,
        GetCookiesCompletedHandler, ProcessFailedEventHandler, WebMessageReceivedEventHandler,
        take_pwstr,
    };
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, MSG,
        PostMessageW, PostQuitMessage, RegisterClassW, SetTimer, TranslateMessage, WM_APP,
        WM_CLOSE, WM_DESTROY, WM_TIMER, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    use windows::core::{Interface, PCWSTR, PWSTR, w};

    use super::{Shared, idle_teardown, on_page_event};

    const PAGE: &str = include_str!("player.html");
    const FRAME_HOOK: &str = include_str!("frame_hook.js");
    const HOST_NAME: &str = "mono-spotify.local";
    const WM_WAKE: u32 = WM_APP + 1;
    const TIMER_IDLE: usize = 1;

    /// JSON/JS string literal for a translated message.
    fn js_str(message: &str) -> String {
        serde_json::to_string(message).unwrap_or_else(|_| "\"\"".into())
    }

    struct Host {
        shared: Arc<Mutex<Shared>>,
        controller: Option<ICoreWebView2Controller>,
        webview: Option<ICoreWebView2>,
    }

    thread_local! {
        static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn hwnd_of(s: &Shared) -> Option<HWND> {
        (s.hwnd != 0).then_some(HWND(s.hwnd as *mut _))
    }

    /// Ask the host thread to run pending commands.
    pub fn wake(s: &Shared) {
        if let Some(h) = hwnd_of(s) {
            unsafe {
                let _ = PostMessageW(Some(h), WM_WAKE, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// Ask the host thread to shut down.
    pub fn close(s: &Shared) {
        if let Some(h) = hwnd_of(s) {
            unsafe {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// WebView2 data lives under local app data (it is a cache, not settings),
    /// or inside `MONO_DATA_DIR` for a development instance.
    fn base_dir() -> PathBuf {
        if std::env::var_os("MONO_DATA_DIR").is_some() {
            return mono_core::storage::data_dir().join("webview");
        }
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .map(|p| p.join("Mono"))
            .unwrap_or_else(mono_core::storage::data_dir)
    }

    pub fn run(shared: Arc<Mutex<Shared>>, cookies: Vec<(String, String)>) {
        if let Err(e) = run_inner(&shared, cookies) {
            log::warn!("spotify player host failed: {e}");
            shared
                .lock()
                .fail(t!("spotify.start_failed", error = e).into_owned());
        }
        HOST.with(|h| {
            if let Some(host) = h.borrow_mut().take()
                && let Some(c) = host.controller
            {
                unsafe {
                    let _ = c.Close();
                }
            }
        });
        let mut s = shared.lock();
        s.alive = false;
        s.page_ready = false;
        s.hwnd = 0;
        log::info!("spotify player host stopped");
    }

    fn run_inner(
        shared: &Arc<Mutex<Shared>>,
        cookies: Vec<(String, String)>,
    ) -> anyhow::Result<()> {
        let base = base_dir();
        let profile = base.join("spotify-webview");
        let page_dir = base.join("spotify-player");
        std::fs::create_dir_all(&profile)?;
        std::fs::create_dir_all(&page_dir)?;
        let page = PAGE
            .replace("__MONO_MSG_FATAL__", &js_str(&t!("spotify.page_fatal")))
            .replace("__MONO_MSG_LOGIN__", &js_str(&t!("spotify.page_login")))
            .replace("__MONO_MSG_TIMEOUT__", &js_str(&t!("spotify.page_timeout")))
            .replace("__MONO_MSG_ERROR__", &js_str(&t!("spotify.page_error")));
        std::fs::write(page_dir.join("index.html"), page)?;

        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        struct ComGuard;
        impl Drop for ComGuard {
            fn drop(&mut self) {
                unsafe { CoUninitialize() };
            }
        }
        let _com = ComGuard;

        let hinstance = unsafe { GetModuleHandleW(None) }?;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: w!("MonoSpotifyPlayer"),
            ..Default::default()
        };
        unsafe { RegisterClassW(&wc) };
        // Never shown: a tool window has no taskbar entry either way.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("MonoSpotifyPlayer"),
                w!("Mono Spotify"),
                WS_POPUP,
                0,
                0,
                480,
                240,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
        }?;
        HOST.with(|h| {
            *h.borrow_mut() = Some(Host {
                shared: shared.clone(),
                controller: None,
                webview: None,
            })
        });
        shared.lock().hwnd = hwnd.0 as isize;
        unsafe {
            // Idle check; also a debug heartbeat of the audio state.
            let period = if log::log_enabled!(log::Level::Debug) {
                5_000
            } else {
                30_000
            };
            let _ = SetTimer(Some(hwnd), TIMER_IDLE, period, None);
        }

        let options = CoreWebView2EnvironmentOptions::default();
        unsafe {
            options.set_additional_browser_arguments(
                [
                    "--autoplay-policy=no-user-gesture-required",
                    "--disable-gpu",
                    "--disable-gpu-compositing",
                    // Mono owns SMTC / media keys, not the hidden WebView.
                    "--disable-features=HardwareMediaKeyHandling,MediaSessionService",
                ]
                .join(" "),
            );
            // Edge tracking prevention can block open.spotify.com cookies in the embed iframe.
            options.set_enable_tracking_prevention(false);
        }
        let options: ICoreWebView2EnvironmentOptions = options.into();
        let page_dir_w = wide(&page_dir.to_string_lossy());
        let env_handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |hr, env: Option<ICoreWebView2Environment>| {
                let env = match (hr, env) {
                    (Ok(()), Some(env)) => env,
                    (Err(e), _) => {
                        fail_host(&t!("spotify.webview2_init_failed", error = e));
                        return Ok(());
                    }
                    _ => return Ok(()),
                };
                let page_dir_w = page_dir_w.clone();
                let cookies = cookies.clone();
                let ctrl_handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                    move |hr, ctrl: Option<ICoreWebView2Controller>| {
                        let ctrl = match (hr, ctrl) {
                            (Ok(()), Some(c)) => c,
                            (Err(e), _) => {
                                fail_host(&t!("spotify.webview2_create_failed", error = e));
                                return Ok(());
                            }
                            _ => return Ok(()),
                        };
                        if let Err(e) = setup(hwnd, ctrl, &page_dir_w, &cookies) {
                            fail_host(&t!("spotify.webview2_config_failed", error = e));
                        }
                        Ok(())
                    },
                ));
                unsafe { env.CreateCoreWebView2Controller(hwnd, &ctrl_handler) }
            },
        ));
        let profile_w = wide(&profile.to_string_lossy());
        unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(profile_w.as_ptr()),
                &options,
                &env_handler,
            )?;
        }
        log::info!("spotify player host started");

        let mut msg = MSG::default();
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        Ok(())
    }

    fn fail_host(msg: &str) {
        HOST.with(|h| {
            if let Some(host) = h.borrow().as_ref() {
                let mut s = host.shared.lock();
                s.fail(msg.to_string());
                close(&s);
            }
        });
    }

    fn setup(
        hwnd: HWND,
        ctrl: ICoreWebView2Controller,
        page_dir_w: &[u16],
        cookies: &[(String, String)],
    ) -> windows::core::Result<()> {
        unsafe {
            ctrl.SetBounds(RECT {
                left: 0,
                top: 0,
                right: 480,
                bottom: 240,
            })?;
            // The window stays hidden, but the WebView must count as visible:
            // invisible WebViews are throttled and stop playing.
            ctrl.SetIsVisible(true)?;
            let wv: ICoreWebView2 = ctrl.CoreWebView2()?;
            if std::env::var("MONO_DEV_MUTE").is_ok_and(|v| v == "1") {
                wv.cast::<ICoreWebView2_8>()?.SetIsMuted(true)?;
            }
            wv.cast::<ICoreWebView2_3>()?
                .SetVirtualHostNameToFolderMapping(
                    PCWSTR(wide(HOST_NAME).as_ptr()),
                    PCWSTR(page_dir_w.as_ptr()),
                    COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW,
                )?;
            let hook = wide(FRAME_HOOK);
            wv.AddScriptToExecuteOnDocumentCreated(
                PCWSTR(hook.as_ptr()),
                &AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(|_, _| {
                    Ok(())
                })),
            )?;
            let mut token = 0i64;
            wv.add_WebMessageReceived(
                &WebMessageReceivedEventHandler::create(Box::new(|_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let mut p = PWSTR::null();
                    if args.TryGetWebMessageAsString(&mut p).is_ok()
                        && let Ok(ev) = serde_json::from_str(&take_pwstr(p))
                    {
                        let shared = HOST.with(|h| h.borrow().as_ref().map(|h| h.shared.clone()));
                        if let Some(shared) = shared
                            && on_page_event(&shared, &ev)
                        {
                            run_pending();
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            wv.add_ProcessFailed(
                &ProcessFailedEventHandler::create(Box::new(|_, _| {
                    log::warn!("spotify player: WebView2 process failed");
                    fail_host(&t!("spotify.crashed"));
                    Ok(())
                })),
                &mut token,
            )?;
            HOST.with(|h| {
                if let Some(host) = h.borrow_mut().as_mut() {
                    host.controller = Some(ctrl.clone());
                    host.webview = Some(wv.clone());
                }
            });
            sign_in_and_navigate(&wv, cookies)?;
        }
        let _ = hwnd;
        Ok(())
    }

    /// Replace the profile's cookies with the provider session, then open the
    /// player page (after a cookie read-back, so the writes have landed).
    fn sign_in_and_navigate(
        wv: &ICoreWebView2,
        cookies: &[(String, String)],
    ) -> windows::core::Result<()> {
        let manager = unsafe { wv.cast::<ICoreWebView2_2>()?.CookieManager()? };
        unsafe {
            manager.DeleteAllCookies()?;
            let expires = (mono_core::now_ms() / 1000 + 365 * 24 * 3600) as f64;
            for (name, value) in cookies {
                let c = manager.CreateCookie(
                    PCWSTR(wide(name).as_ptr()),
                    PCWSTR(wide(value).as_ptr()),
                    PCWSTR(wide(".spotify.com").as_ptr()),
                    PCWSTR(wide("/").as_ptr()),
                )?;
                c.SetIsSecure(true)?;
                c.SetSameSite(COREWEBVIEW2_COOKIE_SAME_SITE_KIND_NONE)?;
                c.SetIsHttpOnly(name == "sp_dc" || name == "sp_key")?;
                c.SetExpires(expires)?;
                manager.AddOrUpdateCookie(&c)?;
            }
        }
        let wv2 = wv.clone();
        let url = wide(&format!("https://{HOST_NAME}/index.html"));
        let handler = GetCookiesCompletedHandler::create(Box::new(
            move |_, _: Option<ICoreWebView2CookieList>| unsafe {
                wv2.Navigate(PCWSTR(url.as_ptr()))
            },
        ));
        unsafe { manager.GetCookies(PCWSTR(wide("https://open.spotify.com").as_ptr()), &handler) }
    }

    /// Runs queued commands once the page is ready.
    fn run_pending() {
        let Some((shared, wv)) = HOST.with(|h| {
            h.borrow()
                .as_ref()
                .and_then(|h| h.webview.clone().map(|wv| (h.shared.clone(), wv)))
        }) else {
            return;
        };
        let cmds = {
            let mut s = shared.lock();
            if !s.page_ready {
                return;
            }
            std::mem::take(&mut s.pending)
        };
        for cmd in cmds {
            let js = wide(&format!("window.mono && window.mono.cmd({cmd})"));
            unsafe {
                let _ = wv.ExecuteScript(
                    PCWSTR(js.as_ptr()),
                    &ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(()))),
                );
            }
        }
    }

    /// Whether the WebView is actually producing sound (true even when muted).
    fn playing_audio() -> bool {
        HOST.with(|h| {
            h.borrow()
                .as_ref()
                .and_then(|h| h.webview.as_ref())
                .and_then(|wv| wv.cast::<ICoreWebView2_8>().ok())
                .is_some_and(|wv8| {
                    let mut b = windows::core::BOOL::default();
                    unsafe { wv8.IsDocumentPlayingAudio(&mut b).is_ok() && b.as_bool() }
                })
        })
    }

    fn idle_check(hwnd: HWND) {
        log::debug!("spotify player: audio playing = {}", playing_audio());
        let idle = HOST.with(|h| {
            h.borrow().as_ref().is_some_and(|host| {
                host.shared
                    .lock()
                    .idle_since
                    .is_some_and(|t| Instant::now().duration_since(t) > idle_teardown())
            })
        });
        if idle {
            log::info!("spotify player idle, releasing WebView");
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
        }
    }

    extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_WAKE => {
                run_pending();
                LRESULT(0)
            }
            WM_TIMER if wp.0 == TIMER_IDLE => {
                idle_check(hwnd);
                LRESULT(0)
            }
            WM_CLOSE => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }
}

#[cfg(not(windows))]
mod host {
    use rust_i18n::t;
    use std::sync::Arc;

    use parking_lot::Mutex;

    use super::Shared;

    pub fn wake(_: &Shared) {}
    pub fn close(_: &Shared) {}
    pub fn run(shared: Arc<Mutex<Shared>>, _: Vec<(String, String)>) {
        let mut s = shared.lock();
        s.fail(t!("spotify.unsupported_os").into_owned());
        s.alive = false;
    }
}
