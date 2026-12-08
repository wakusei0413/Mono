//! Native Windows touchscreen bridge (`WM_POINTER*` -> GPUI `PlatformInput::Touch`).
//!
//! `gpui-pre-windows` routes precision touchpads (`PT_TOUCHPAD`) through Direct
//! Manipulation, while leaving touchscreen contacts (`PT_TOUCH`) to fall through
//! to `DefWindowProcW`'s legacy mouse emulation (which causes finger drags to
//! select text or click instead of scrolling).
//!
//! Meanwhile, GPUI core (`gestures.rs`) and `gpui-kit` (`Slider`, `Scrollbar`,
//! `ContextMenu`, `TextSelection`) already ship a complete portable touch
//! gesture stack: taps, multi-taps, pan scrolling with iOS-style closed-form
//! kinetic momentum, catch-a-fling, axis locking, `LongPressEvent`, and direct
//! `TouchDragEvent`.
//!
//! This module subclasses the Win32 `HWND` via `SetWindowSubclass` to intercept
//! client-area `PT_TOUCH` pointer messages, blocks legacy mouse promotion by
//! returning `0`, and feeds `gpui::TouchEvent` (including hardware prediction
//! and pressure) straight into GPUI's main-thread event dispatcher without
//! re-entrancy. Mouse, precision touchpad, stylus (`PT_PEN`), and non-client
//! title-bar touch dragging (`WM_NCPOINTER*`) pass through untouched.

use std::collections::HashMap;

use gpui_kit::{TouchEvent, TouchId, TouchPhase, point, px};

#[derive(Debug, Clone, PartialEq)]
struct RawTouchEvent {
    id: TouchId,
    phase: TouchPhase,
    pos_px: (i32, i32),
    predicted_px: Option<(i32, i32)>,
    force: Option<f32>,
}

impl RawTouchEvent {
    fn into_gpui(self, scale_factor: f32) -> TouchEvent {
        let scale = scale_factor.max(0.01);
        let to_logical = |(x, y): (i32, i32)| point(px(x as f32 / scale), px(y as f32 / scale));
        TouchEvent {
            id: self.id,
            phase: self.phase,
            position: to_logical(self.pos_px),
            predicted_position: self.predicted_px.map(to_logical),
            force: self.force,
        }
    }
}

/// Maps Win32's reusable 16-bit pointer IDs to strictly monotonic [`TouchId`]s,
/// matching GPUI's contract that a window must never reuse a touch identifier.
struct TouchIdMap {
    next: u64,
    active: HashMap<u32, TouchId>,
}

impl TouchIdMap {
    fn new() -> Self {
        Self {
            next: 1,
            active: HashMap::new(),
        }
    }

    fn start(&mut self, pointer_id: u32) -> TouchId {
        let id = TouchId(self.next);
        self.next = self.next.wrapping_add(1).max(1);
        self.active.insert(pointer_id, id);
        id
    }

    fn get(&self, pointer_id: u32) -> Option<TouchId> {
        self.active.get(&pointer_id).copied()
    }

    fn end(&mut self, pointer_id: u32) -> Option<TouchId> {
        self.active.remove(&pointer_id)
    }

    fn drain_all(&mut self) -> Vec<(u32, TouchId)> {
        self.active.drain().collect()
    }
}

/// Collapse consecutive `Moved` samples for the same touch within a single
/// drained batch so GPUI's `VelocityTracker` doesn't see multiple positions
/// stamped with identical `Instant::now()` values after a slow frame.
fn coalesce_batch(batch: Vec<RawTouchEvent>) -> Vec<RawTouchEvent> {
    let mut out: Vec<RawTouchEvent> = Vec::with_capacity(batch.len());
    for ev in batch {
        if ev.phase == TouchPhase::Moved
            && let Some(prev) = out.last_mut()
            && prev.phase == TouchPhase::Moved
            && prev.id == ev.id
        {
            *prev = ev;
            continue;
        }
        out.push(ev);
    }
    out
}

#[cfg(any(target_os = "windows", test))]
fn normalize_pressure(pressure: u32) -> f32 {
    (pressure as f32 / 1024.0).clamp(0.0, 1.0)
}

#[cfg(target_os = "windows")]
mod win {
    use std::collections::HashMap;
    use std::sync::OnceLock;

    use gpui_kit::{App, InputEvent as _, Task, TouchPhase, Window};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use tokio::sync::mpsc;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::UI::Input::Pointer::{
        POINTER_FLAG_CANCELED, POINTER_FLAG_CONFIDENCE, POINTER_FLAG_INCONTACT, POINTER_INFO,
        POINTER_TOUCH_INFO,
    };
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        POINTER_INPUT_TYPE, PT_TOUCH, WA_INACTIVE, WM_ACTIVATE, WM_CANCELMODE, WM_NCDESTROY,
        WM_POINTERCAPTURECHANGED, WM_POINTERDOWN, WM_POINTERENTER, WM_POINTERLEAVE, WM_POINTERUP,
        WM_POINTERUPDATE,
    };
    use windows::core::{BOOL, w};

    use super::{RawTouchEvent, TouchIdMap, coalesce_batch, normalize_pressure};

    type GetPointerTypeFn = unsafe extern "system" fn(u32, *mut POINTER_INPUT_TYPE) -> BOOL;
    type GetPointerInfoFn = unsafe extern "system" fn(u32, *mut POINTER_INFO) -> BOOL;
    type GetPointerTouchInfoFn = unsafe extern "system" fn(u32, *mut POINTER_TOUCH_INFO) -> BOOL;

    /// Dynamically resolved Win8+ `WM_POINTER*` APIs so `mono.exe` has zero static
    /// dependency on `user32!GetPointer*` (missing on Windows 7).
    struct PointerApi {
        get_pointer_type: GetPointerTypeFn,
        get_pointer_info: GetPointerInfoFn,
        get_pointer_touch_info: GetPointerTouchInfoFn,
    }

    static POINTER_API: OnceLock<Option<PointerApi>> = OnceLock::new();

    fn pointer_api() -> Option<&'static PointerApi> {
        POINTER_API
            .get_or_init(|| unsafe {
                let get_pointer_type =
                    crate::win7_compat::get_proc(w!("user32.dll"), c"GetPointerType")?;
                let get_pointer_info =
                    crate::win7_compat::get_proc(w!("user32.dll"), c"GetPointerInfo")?;
                let get_pointer_touch_info =
                    crate::win7_compat::get_proc(w!("user32.dll"), c"GetPointerTouchInfo")?;
                Some(PointerApi {
                    get_pointer_type: std::mem::transmute::<
                        *const std::ffi::c_void,
                        GetPointerTypeFn,
                    >(get_pointer_type),
                    get_pointer_info: std::mem::transmute::<
                        *const std::ffi::c_void,
                        GetPointerInfoFn,
                    >(get_pointer_info),
                    get_pointer_touch_info: std::mem::transmute::<
                        *const std::ffi::c_void,
                        GetPointerTouchInfoFn,
                    >(get_pointer_touch_info),
                })
            })
            .as_ref()
    }

    /// `TOUCH_MASK_PRESSURE` from `winuser.h`.
    const TOUCH_MASK_PRESSURE: u32 = 0x0000_0004;

    /// Unique subclass ID (`"MONO"` in ASCII).
    const TOUCH_SUBCLASS_ID: usize = 0x4D4F_4E4F;

    struct SubclassState {
        tx: mpsc::UnboundedSender<RawTouchEvent>,
        ids: TouchIdMap,
        last_pos: HashMap<u32, (i32, i32)>,
    }

    impl SubclassState {
        fn cancel_all(&mut self) {
            for (pid, id) in self.ids.drain_all() {
                let pos_px = self.last_pos.remove(&pid).unwrap_or((0, 0));
                let _ = self.tx.send(RawTouchEvent {
                    id,
                    phase: TouchPhase::Cancelled,
                    pos_px,
                    predicted_px: None,
                    force: None,
                });
            }
            self.last_pos.clear();
        }
    }

    struct TouchSample {
        pos_px: (i32, i32),
        predicted_px: Option<(i32, i32)>,
        force: Option<f32>,
        in_contact: bool,
        confident: bool,
        canceled: bool,
    }

    pub struct WindowsTouch {
        _task: Task<()>,
    }

    impl WindowsTouch {
        pub fn install(window: &mut Window, cx: &mut App) -> Option<Self> {
            // `WM_POINTER*` was introduced in Windows 8; skip cleanly on Windows 7.
            pointer_api()?;
            let hwnd = match HasWindowHandle::window_handle(window).ok()?.as_raw() {
                RawWindowHandle::Win32(h) => HWND(h.hwnd.get() as *mut _),
                _ => return None,
            };

            let (tx, mut rx) = mpsc::unbounded_channel::<RawTouchEvent>();
            let state = Box::new(SubclassState {
                tx,
                ids: TouchIdMap::new(),
                last_pos: HashMap::new(),
            });
            let state_ptr = Box::into_raw(state);

            let ok = unsafe {
                SetWindowSubclass(
                    hwnd,
                    Some(touch_subclass_proc),
                    TOUCH_SUBCLASS_ID,
                    state_ptr as usize,
                )
            };
            if !ok.as_bool() {
                // Reclaim allocation on failure.
                unsafe {
                    drop(Box::from_raw(state_ptr));
                }
                log::warn!("failed to install Windows touch subclass");
                return None;
            }

            let task = window.spawn(cx, async move |cx| {
                while let Some(first) = rx.recv().await {
                    let mut batch = vec![first];
                    while let Ok(next) = rx.try_recv() {
                        batch.push(next);
                    }
                    let batch = coalesce_batch(batch);
                    let res = cx.update(|window, cx| {
                        let scale = window.scale_factor();
                        for ev in batch {
                            let touch = ev.into_gpui(scale);
                            window.dispatch_event(touch.to_platform_input(), cx);
                        }
                    });
                    if res.is_err() {
                        break;
                    }
                }
            });

            log::info!("installed Windows touchscreen WM_POINTER bridge");
            Some(Self { _task: task })
        }
    }

    fn pointer_id_from_wparam(wparam: WPARAM) -> u32 {
        (wparam.0 & 0xFFFF) as u32
    }

    fn is_touch_pointer(pointer_id: u32) -> bool {
        let Some(api) = pointer_api() else {
            return false;
        };
        let mut ptype = POINTER_INPUT_TYPE::default();
        unsafe { (api.get_pointer_type)(pointer_id, &mut ptype).as_bool() && ptype == PT_TOUCH }
    }

    fn screen_to_client(hwnd: HWND, mut pt: POINT) -> (i32, i32) {
        unsafe {
            let _ = ScreenToClient(hwnd, &mut pt);
        }
        (pt.x, pt.y)
    }

    fn lparam_screen_point(lparam: LPARAM) -> POINT {
        POINT {
            x: (lparam.0 & 0xFFFF) as i16 as i32,
            y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
        }
    }

    fn sample_touch(
        hwnd: HWND,
        pointer_id: u32,
        lparam: LPARAM,
        include_prediction: bool,
    ) -> TouchSample {
        if let Some(api) = pointer_api() {
            let mut touch_info = POINTER_TOUCH_INFO::default();
            if unsafe { (api.get_pointer_touch_info)(pointer_id, &mut touch_info).as_bool() } {
                let pi = touch_info.pointerInfo;
                let raw_pt = if pi.ptPixelLocationRaw.x != 0 || pi.ptPixelLocationRaw.y != 0 {
                    pi.ptPixelLocationRaw
                } else {
                    pi.ptPixelLocation
                };
                let pos_px = screen_to_client(hwnd, raw_pt);
                let predicted_px = (include_prediction
                    && (pi.ptPixelLocation.x != 0 || pi.ptPixelLocation.y != 0)
                    && (pi.ptPixelLocation.x != raw_pt.x || pi.ptPixelLocation.y != raw_pt.y))
                    .then(|| screen_to_client(hwnd, pi.ptPixelLocation));
                let force = ((touch_info.touchMask & TOUCH_MASK_PRESSURE) != 0)
                    .then(|| normalize_pressure(touch_info.pressure));
                return TouchSample {
                    pos_px,
                    predicted_px,
                    force,
                    in_contact: pi.pointerFlags.contains(POINTER_FLAG_INCONTACT),
                    confident: pi.pointerFlags.contains(POINTER_FLAG_CONFIDENCE),
                    canceled: pi.pointerFlags.contains(POINTER_FLAG_CANCELED),
                };
            }

            let mut pi = POINTER_INFO::default();
            if unsafe { (api.get_pointer_info)(pointer_id, &mut pi).as_bool() } {
                let raw_pt = if pi.ptPixelLocationRaw.x != 0 || pi.ptPixelLocationRaw.y != 0 {
                    pi.ptPixelLocationRaw
                } else {
                    pi.ptPixelLocation
                };
                let pos_px = screen_to_client(hwnd, raw_pt);
                return TouchSample {
                    pos_px,
                    predicted_px: None,
                    force: None,
                    in_contact: pi.pointerFlags.contains(POINTER_FLAG_INCONTACT),
                    confident: pi.pointerFlags.contains(POINTER_FLAG_CONFIDENCE),
                    canceled: pi.pointerFlags.contains(POINTER_FLAG_CANCELED),
                };
            }
        }

        let pos_px = screen_to_client(hwnd, lparam_screen_point(lparam));
        TouchSample {
            pos_px,
            predicted_px: None,
            force: None,
            in_contact: true,
            confident: true,
            canceled: false,
        }
    }

    unsafe extern "system" fn touch_subclass_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        uid_subclass: usize,
        dw_ref_data: usize,
    ) -> LRESULT {
        if dw_ref_data == 0 {
            return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        }

        if msg == WM_NCDESTROY {
            unsafe {
                let _ = RemoveWindowSubclass(hwnd, Some(touch_subclass_proc), uid_subclass);
                drop(Box::from_raw(dw_ref_data as *mut SubclassState));
                return DefSubclassProc(hwnd, msg, wparam, lparam);
            }
        }

        let state = unsafe { &mut *(dw_ref_data as *mut SubclassState) };
        if state.tx.is_closed() {
            return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        }

        match msg {
            WM_POINTERDOWN => {
                let pid = pointer_id_from_wparam(wparam);
                if !is_touch_pointer(pid) {
                    return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
                }
                let sample = sample_touch(hwnd, pid, lparam, false);
                if !sample.confident || sample.canceled {
                    // Reject non-confident (palm) touches without promoting to mouse.
                    return LRESULT(0);
                }
                let id = state.ids.start(pid);
                state.last_pos.insert(pid, sample.pos_px);
                let _ = state.tx.send(RawTouchEvent {
                    id,
                    phase: TouchPhase::Started,
                    pos_px: sample.pos_px,
                    predicted_px: None,
                    force: sample.force,
                });
                LRESULT(0)
            }
            WM_POINTERUPDATE => {
                let pid = pointer_id_from_wparam(wparam);
                let tracked = state.ids.get(pid);
                if tracked.is_none() && !is_touch_pointer(pid) {
                    return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
                }
                if let Some(id) = tracked {
                    let sample = sample_touch(hwnd, pid, lparam, true);
                    if sample.canceled || !sample.confident {
                        state.ids.end(pid);
                        state.last_pos.remove(&pid);
                        let _ = state.tx.send(RawTouchEvent {
                            id,
                            phase: TouchPhase::Cancelled,
                            pos_px: sample.pos_px,
                            predicted_px: None,
                            force: None,
                        });
                    } else if sample.in_contact {
                        state.last_pos.insert(pid, sample.pos_px);
                        let _ = state.tx.send(RawTouchEvent {
                            id,
                            phase: TouchPhase::Moved,
                            pos_px: sample.pos_px,
                            predicted_px: sample.predicted_px,
                            force: sample.force,
                        });
                    }
                }
                LRESULT(0)
            }
            WM_POINTERUP => {
                let pid = pointer_id_from_wparam(wparam);
                if let Some(id) = state.ids.end(pid) {
                    let sample = sample_touch(hwnd, pid, lparam, false);
                    let pos_px = if sample.pos_px == (0, 0) {
                        state.last_pos.remove(&pid).unwrap_or(sample.pos_px)
                    } else {
                        state.last_pos.remove(&pid);
                        sample.pos_px
                    };
                    let phase = if sample.canceled {
                        TouchPhase::Cancelled
                    } else {
                        TouchPhase::Ended
                    };
                    let _ = state.tx.send(RawTouchEvent {
                        id,
                        phase,
                        pos_px,
                        predicted_px: None,
                        force: None,
                    });
                    return LRESULT(0);
                }
                if is_touch_pointer(pid) {
                    return LRESULT(0);
                }
                unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
            }
            WM_POINTERCAPTURECHANGED => {
                let pid = pointer_id_from_wparam(wparam);
                if let Some(id) = state.ids.end(pid) {
                    let pos_px = state.last_pos.remove(&pid).unwrap_or((0, 0));
                    let _ = state.tx.send(RawTouchEvent {
                        id,
                        phase: TouchPhase::Cancelled,
                        pos_px,
                        predicted_px: None,
                        force: None,
                    });
                    return LRESULT(0);
                }
                if is_touch_pointer(pid) {
                    return LRESULT(0);
                }
                unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
            }
            WM_POINTERENTER | WM_POINTERLEAVE => {
                let pid = pointer_id_from_wparam(wparam);
                if is_touch_pointer(pid) {
                    return LRESULT(0);
                }
                unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
            }
            WM_CANCELMODE => {
                state.cancel_all();
                unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
            }
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                    state.cancel_all();
                }
                unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
            }
            _ => unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) },
        }
    }
}

#[cfg(target_os = "windows")]
pub use win::WindowsTouch;

#[cfg(not(target_os = "windows"))]
pub struct WindowsTouch;

#[cfg(not(target_os = "windows"))]
impl WindowsTouch {
    pub fn install(_window: &mut gpui_kit::Window, _cx: &mut gpui_kit::App) -> Option<Self> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touch_id_map_never_reuses_ids() {
        let mut map = TouchIdMap::new();
        let a = map.start(7);
        assert_eq!(map.get(7), Some(a));
        assert_eq!(map.end(7), Some(a));
        assert_eq!(map.get(7), None);

        // Reusing Win32 pointer_id 7 must produce a strictly newer TouchId.
        let b = map.start(7);
        assert_ne!(a, b);
        assert!(b > a);
    }

    #[test]
    fn coalesces_consecutive_moved_for_same_touch_only() {
        let ev = |id: u64, phase: TouchPhase, x: i32| RawTouchEvent {
            id: TouchId(id),
            phase,
            pos_px: (x, 0),
            predicted_px: None,
            force: None,
        };
        let batch = vec![
            ev(1, TouchPhase::Started, 0),
            ev(1, TouchPhase::Moved, 10),
            ev(1, TouchPhase::Moved, 20),
            ev(1, TouchPhase::Moved, 30),
            ev(1, TouchPhase::Ended, 30),
        ];
        let out = coalesce_batch(batch);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].phase, TouchPhase::Started);
        assert_eq!(out[1].phase, TouchPhase::Moved);
        assert_eq!(out[1].pos_px, (30, 0));
        assert_eq!(out[2].phase, TouchPhase::Ended);
    }

    #[test]
    fn scales_physical_client_coords_to_logical_pixels() {
        let raw = RawTouchEvent {
            id: TouchId(3),
            phase: TouchPhase::Moved,
            pos_px: (150, 300),
            predicted_px: Some((165, 315)),
            force: Some(normalize_pressure(512)),
        };
        let ev = raw.into_gpui(1.5);
        assert_eq!(ev.position, point(px(100.), px(200.)));
        assert_eq!(ev.predicted_position, Some(point(px(110.), px(210.))));
        assert_eq!(ev.force, Some(0.5));
    }
}
