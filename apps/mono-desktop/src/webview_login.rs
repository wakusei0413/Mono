//! Ephemeral native Edge WebView2 login window (Windows).
//!
//! Only spawned on demand when the user clicks "网页登录", running on its own
//! STA thread with an isolated temporary user-data directory. As soon as the
//! site redirects back to `target_host` and the `required` auth cookies
//! (e.g. YouTube's `SAPISID` + `SID`, Spotify's `sp_dc`) appear, we read all
//! cookies (including `HttpOnly`) via
//! `ICoreWebView2CookieManager`, close and destroy the window, clean up the
//! temp directory, and return the Cookie header string. Zero resident memory.

use anyhow::Result;
use rust_i18n::t;

/// Cookie names that prove a finished sign-in: one name from every group.
pub type RequiredCookies = &'static [&'static [&'static str]];

/// How a platform's web sign-in is detected in the login window.
pub struct WebLogin {
    /// The page the site lands on after signing in.
    pub target_host: &'static str,
    /// URL whose cookies are read.
    pub cookie_uri: &'static str,
    pub required: RequiredCookies,
    /// Label of the button that opens the window.
    pub button: String,
}

pub fn web_login(provider: mono_core::ProviderId) -> Option<WebLogin> {
    use mono_core::ProviderId;
    match provider {
        ProviderId::YouTubeMusic => Some(WebLogin {
            target_host: "music.youtube.com",
            cookie_uri: "https://music.youtube.com",
            required: &[
                &["SAPISID", "__Secure-3PAPISID", "__Secure-1PAPISID"],
                &["SID", "__Secure-3PSID", "__Secure-1PSID"],
            ],
            button: t!("webview.google").into_owned(),
        }),
        ProviderId::Spotify => Some(WebLogin {
            target_host: "open.spotify.com",
            cookie_uri: "https://open.spotify.com",
            required: &[&["sp_dc"]],
            button: t!("webview.spotify").into_owned(),
        }),
        ProviderId::AppleMusic => Some(WebLogin {
            target_host: "music.apple.com",
            cookie_uri: "https://music.apple.com",
            required: &[&["media-user-token"]],
            button: t!("webview.applemusic").into_owned(),
        }),
        _ => None,
    }
}

#[cfg(target_os = "windows")]
pub async fn login_for_cookies(
    title: String,
    login_url: String,
    target_host: String,
    cookie_uri: String,
    required: RequiredCookies,
) -> Result<String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("mono-webview-login".into())
        .spawn(move || {
            let res =
                win::run_login_window(&title, &login_url, &target_host, &cookie_uri, required);
            let _ = tx.send(res);
        })
        .map_err(|e| anyhow::anyhow!(t!("webview.thread_failed", error = e).into_owned()))?;

    rx.await
        .map_err(|_| anyhow::anyhow!(t!("webview.window_closed").into_owned()))?
}

#[cfg(not(target_os = "windows"))]
pub async fn login_for_cookies(
    _title: String,
    _login_url: String,
    _target_host: String,
    _cookie_uri: String,
    _required: RequiredCookies,
) -> Result<String> {
    anyhow::bail!(t!("webview.unsupported_os").into_owned())
}

#[cfg(target_os = "windows")]
mod win {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::rc::Rc;

    use anyhow::{Result, anyhow, bail};
    use rust_i18n::t;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2_2,
        ICoreWebView2Controller, ICoreWebView2CookieList, ICoreWebView2Environment,
    };
    use webview2_com::{
        CreateCoreWebView2ControllerCompletedHandler,
        CreateCoreWebView2EnvironmentCompletedHandler, GetCookiesCompletedHandler, take_pwstr,
    };
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow,
        DispatchMessageW, GWLP_USERDATA, GetClientRect, GetMessageW, GetSystemMetrics,
        GetWindowLongPtrW, IDC_ARROW, KillTimer, LoadCursorW, MSG, PostMessageW, PostQuitMessage,
        RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, SetForegroundWindow, SetTimer,
        SetWindowLongPtrW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WM_DESTROY, WM_SIZE,
        WM_TIMER, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };
    use windows::core::{Interface, PCWSTR, PWSTR};

    const TIMER_CHECK_COOKIES: usize = 1;
    static LOGIN_DIR_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

    fn cleanup_stale_login_dirs() {
        let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
            return;
        };
        let cutoff = std::time::SystemTime::now()
            .checked_sub(std::time::Duration::from_secs(3600));
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("mono-web-login-") {
                continue;
            }
            let is_stale = cutoff.is_some_and(|cut| {
                entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .is_ok_and(|mtime| mtime < cut)
            });
            if is_stale {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    struct WindowState {
        hwnd: HWND,
        controller: Option<ICoreWebView2Controller>,
        webview: Option<ICoreWebView2>,
        target_host: String,
        cookie_uri: String,
        required: super::RequiredCookies,
        checking: bool,
        result: Option<Result<String>>,
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    pub fn run_login_window(
        title: &str,
        login_url: &str,
        target_host: &str,
        cookie_uri: &str,
        required: super::RequiredCookies,
    ) -> Result<String> {
        cleanup_stale_login_dirs();
        let seq = LOGIN_DIR_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temp_dir = std::env::temp_dir().join(format!(
            "mono-web-login-{}-{}-{}",
            std::process::id(),
            mono_core::now_ms(),
            seq
        ));
        let _ = std::fs::create_dir_all(&temp_dir);

        let res = run_sta(
            &temp_dir,
            title,
            login_url,
            target_host,
            cookie_uri,
            required,
        );

        // Best-effort cleanup of the ephemeral WebView2 profile folder.
        let _ = std::fs::remove_dir_all(&temp_dir);
        res
    }

    fn run_sta(
        user_data_dir: &Path,
        title: &str,
        login_url: &str,
        target_host: &str,
        cookie_uri: &str,
        required: super::RequiredCookies,
    ) -> Result<String> {
        unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            if hr.is_err() {
                bail!(t!("webview.com_init_failed", error = format!("{hr:?}")).into_owned());
            }
        }
        struct ComGuard;
        impl Drop for ComGuard {
            fn drop(&mut self) {
                unsafe { CoUninitialize() };
            }
        }
        let _com = ComGuard;

        let class_name = to_wide("MonoWebView2LoginClass");
        let title_w = to_wide(title);
        let hinstance = unsafe { GetModuleHandleW(None) }
            .map_err(|e| anyhow!(t!("webview.module_handle_failed", error = e).into_owned()))?;

        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as *mut _),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassW(&wc);
        }

        let width = 960;
        let height = 740;
        let (x, y) = unsafe {
            let sw = GetSystemMetrics(SM_CXSCREEN);
            let sh = GetSystemMetrics(SM_CYSCREEN);
            if sw > width && sh > height {
                ((sw - width) / 2, (sh - height) / 2)
            } else {
                (CW_USEDEFAULT, CW_USEDEFAULT)
            }
        };

        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                x,
                y,
                width,
                height,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
        }
        .map_err(|e| anyhow!(t!("webview.create_window_failed", error = e).into_owned()))?;

        let state = Rc::new(RefCell::new(WindowState {
            hwnd,
            controller: None,
            webview: None,
            target_host: target_host.to_string(),
            cookie_uri: cookie_uri.to_string(),
            required,
            checking: false,
            result: None,
        }));

        // Store a weak-like raw pointer in GWLP_USERDATA while the message loop runs.
        let state_ptr = Rc::as_ptr(&state) as isize;
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }

        let login_url_owned = login_url.to_string();
        let state_env = state.clone();
        let data_dir_w = to_wide(&user_data_dir.to_string_lossy());

        let env_handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |hr, env: Option<ICoreWebView2Environment>| {
                if hr.is_err() {
                    fail_and_close(
                        &state_env,
                        anyhow!(
                            t!("webview.webview2_init_failed", error = format!("{hr:?}"))
                                .into_owned()
                        ),
                    );
                    return Ok(());
                }
                let Some(env) = env else {
                    fail_and_close(&state_env, anyhow!(t!("webview.env_empty").into_owned()));
                    return Ok(());
                };
                let hwnd = state_env.borrow().hwnd;
                let state_ctrl = state_env.clone();
                let url_for_nav = login_url_owned.clone();

                let ctrl_handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                    move |hr, controller: Option<ICoreWebView2Controller>| {
                        if hr.is_err() {
                            fail_and_close(
                                &state_ctrl,
                                anyhow!(
                                    t!("webview.create_view_failed", error = format!("{hr:?}"))
                                        .into_owned()
                                ),
                            );
                            return Ok(());
                        }
                        let Some(controller) = controller else {
                            fail_and_close(
                                &state_ctrl,
                                anyhow!(t!("webview.controller_empty").into_owned()),
                            );
                            return Ok(());
                        };
                        unsafe {
                            let mut rect = RECT::default();
                            let _ = GetClientRect(hwnd, &mut rect);
                            let _ = controller.SetBounds(rect);
                            let _ = controller.SetIsVisible(true);
                            match controller.CoreWebView2() {
                                Ok(webview) => {
                                    let url_w = to_wide(&url_for_nav);
                                    let _ = webview.Navigate(PCWSTR(url_w.as_ptr()));
                                    {
                                        let mut st = state_ctrl.borrow_mut();
                                        st.controller = Some(controller);
                                        st.webview = Some(webview);
                                    }
                                    let _ = SetTimer(Some(hwnd), TIMER_CHECK_COOKIES, 1000, None);
                                }
                                Err(e) => {
                                    fail_and_close(
                                        &state_ctrl,
                                        anyhow!(t!("webview.core_failed", error = e).into_owned()),
                                    );
                                }
                            }
                        }
                        Ok(())
                    },
                ));

                unsafe {
                    if let Err(e) = env.CreateCoreWebView2Controller(hwnd, &ctrl_handler) {
                        fail_and_close(
                            &state_env,
                            anyhow!(t!("webview.create_controller_failed", error = e).into_owned()),
                        );
                    }
                }
                Ok(())
            },
        ));

        let create_hr = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                PCWSTR(data_dir_w.as_ptr()),
                None,
                &env_handler,
            )
        };
        if let Err(e) = create_hr {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(hwnd);
            }
            return Err(anyhow!(
                t!("webview.start_edge_failed", error = e).into_owned()
            ));
        }

        // Standard Win32 message loop for this ephemeral login window.
        let mut msg = MSG::default();
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        }

        // Ensure controller is explicitly closed before dropping COM.
        if let Some(ctrl) = state.borrow_mut().controller.take() {
            unsafe {
                let _ = ctrl.Close();
            }
        }
        state.borrow_mut().webview = None;

        state
            .borrow_mut()
            .result
            .take()
            .unwrap_or_else(|| Err(anyhow!(t!("webview.cancelled").into_owned())))
    }

    fn fail_and_close(state: &Rc<RefCell<WindowState>>, err: anyhow::Error) {
        let hwnd = {
            let mut st = state.borrow_mut();
            if st.result.is_none() {
                st.result = Some(Err(err));
            }
            st.hwnd
        };
        unsafe {
            let _ = PostMessageW(
                Some(hwnd),
                windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }

    fn url_matches_host(current_url: &str, target_host: &str) -> bool {
        url::Url::parse(current_url)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.eq_ignore_ascii_case(target_host)))
            .unwrap_or(false)
    }

    fn poll_cookies(state: &Rc<RefCell<WindowState>>) {
        let (webview, target_host, cookie_uri, required) = {
            let st = state.borrow();
            if st.checking || st.result.is_some() {
                return;
            }
            let Some(wv) = st.webview.clone() else {
                return;
            };
            (
                wv,
                st.target_host.clone(),
                st.cookie_uri.clone(),
                st.required,
            )
        };
        // Only query cookies once the user has navigated onto the target host
        // (e.g. `music.youtube.com`) so we don't interrupt Google's sign-in flow.
        // Drop the RefCell borrow before calling COM methods on STA threads.
        let mut src_ptr = PWSTR::null();
        let current_url = unsafe {
            if webview.Source(&mut src_ptr).is_ok() {
                take_pwstr(src_ptr)
            } else {
                String::new()
            }
        };
        if !url_matches_host(&current_url, &target_host) {
            return;
        }
        {
            let mut st = state.borrow_mut();
            if st.checking || st.result.is_some() {
                return;
            }
            st.checking = true;
        }

        let Ok(wv2) = webview.cast::<ICoreWebView2_2>() else {
            state.borrow_mut().checking = false;
            return;
        };
        let Ok(manager) = (unsafe { wv2.CookieManager() }) else {
            state.borrow_mut().checking = false;
            return;
        };

        let uri_w = to_wide(&cookie_uri);
        let state_cb = state.clone();
        let handler = GetCookiesCompletedHandler::create(Box::new(
            move |hr, list: Option<ICoreWebView2CookieList>| {
                state_cb.borrow_mut().checking = false;
                if hr.is_err() {
                    return Ok(());
                }
                let Some(list) = list else {
                    return Ok(());
                };
                let mut map = BTreeMap::<String, String>::new();
                unsafe {
                    let mut count = 0u32;
                    if list.Count(&mut count).is_ok() {
                        for i in 0..count {
                            if let Ok(cookie) = list.GetValueAtIndex(i) {
                                let mut name_ptr = PWSTR::null();
                                let mut val_ptr = PWSTR::null();
                                if cookie.Name(&mut name_ptr).is_ok() {
                                    // Immediately take ownership so CoTaskMemFree runs even if Value() fails.
                                    let name = take_pwstr(name_ptr);
                                    if cookie.Value(&mut val_ptr).is_ok() {
                                        let val = take_pwstr(val_ptr);
                                        let valid = !name.is_empty()
                                            && !val.is_empty()
                                            && (name != "media-user-token" || val.len() >= 40);
                                        if valid {
                                            map.insert(name, val);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                let signed_in = required
                    .iter()
                    .all(|group| group.iter().any(|name| map.contains_key(*name)));

                if signed_in {
                    let cookie_header = map
                        .into_iter()
                        .map(|(k, v)| format!("{k}={v}"))
                        .collect::<Vec<_>>()
                        .join("; ");
                    let hwnd = {
                        let mut st = state_cb.borrow_mut();
                        if st.result.is_none() {
                            st.result = Some(Ok(cookie_header));
                        }
                        st.hwnd
                    };
                    unsafe {
                        let _ = PostMessageW(
                            Some(hwnd),
                            windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
                Ok(())
            },
        ));

        unsafe {
            if manager
                .GetCookies(PCWSTR(uri_w.as_ptr()), &handler)
                .is_err()
            {
                state.borrow_mut().checking = false;
            }
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<WindowState>;
        match msg {
            WM_SIZE => {
                if !ptr.is_null() {
                    let ctrl = unsafe { &*ptr }.borrow().controller.clone();
                    if let Some(ctrl) = ctrl {
                        let mut rect = RECT::default();
                        unsafe {
                            let _ = GetClientRect(hwnd, &mut rect);
                            let _ = ctrl.SetBounds(rect);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_TIMER => {
                if wparam.0 == TIMER_CHECK_COOKIES && !ptr.is_null() {
                    // Reconstruct a temporary Rc without dropping ownership.
                    unsafe {
                        Rc::increment_strong_count(ptr);
                        let rc = Rc::from_raw(ptr);
                        poll_cookies(&rc);
                    }
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_CHECK_COOKIES);
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }
}
