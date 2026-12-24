use super::MonoApp;
use gpui_kit::{Context, Task, Window};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use windows::Foundation::TypedEventHandler;
use windows::UI::Core::PointerEventArgs;
use windows::UI::Input::{
    TouchpadGesturesController as Controller, TouchpadGlobalGestureKinds as Kinds,
};

#[derive(Default)]
struct Swipe {
    origin: Option<(u32, f32, f32)>,
    decided: bool,
}

impl Swipe {
    fn sample(&mut self, id: u32, x: f32, y: f32) -> Option<bool> {
        let &(first, x0, y0) = &*self.origin.get_or_insert((id, x, y));
        if self.decided || first != id {
            return None;
        }
        let (dx, dy) = (x - x0, y - y0);
        // Device coordinates use 96 units per inch; require about 5 mm.
        if dx.abs().max(dy.abs()) < 19.0 {
            return None;
        }
        self.decided = true;
        (dy.abs() > dx.abs() * 1.5).then_some(dy < 0.0)
    }
}

pub(super) struct PlaybackSwipe {
    controller: Controller,
    swipe: Arc<Mutex<Swipe>>,
    tokens: [i64; 3],
    wanted: Rc<Cell<bool>>,
    _task: Task<()>,
}

impl PlaybackSwipe {
    pub(super) fn install(window: &mut Window, cx: &mut Context<MonoApp>) -> Option<Self> {
        if crate::win7_compat::is_legacy_windows() || !Controller::IsSupported().unwrap_or(false) {
            return None;
        }
        Self::try_install(window, cx)
            .map_err(|err| log::warn!("Touchpad registration failed: {err}"))
            .ok()
    }

    fn try_install(window: &mut Window, cx: &mut Context<MonoApp>) -> windows::core::Result<Self> {
        let controller = Controller::CreateForProcess()?;
        controller.SetSupportedGestures(Kinds::ThreeFingerManipulations)?;
        let swipe = Arc::new(Mutex::new(Swipe::default()));
        let (tx, mut rx) = mpsc::unbounded_channel();
        // WinRT callbacks can run off the UI thread. Only send completed gestures to GPUI.
        let tracking = swipe.clone();
        let sample = TypedEventHandler::<Controller, PointerEventArgs>::new(move |_, args| {
            let point = args.ok()?.CurrentPoint()?;
            let id = point.PointerId()?;
            let pos = if point.IsPhysicalPositionSupported().unwrap_or(false) {
                point.PhysicalPosition()?
            } else {
                point.Position()?
            };
            if let Ok(mut gesture) = tracking.lock()
                && let Some(open) = gesture.sample(id, pos.X, pos.Y)
            {
                log::debug!("Three-finger playback swipe: open={open}");
                let _ = tx.send(open);
            }
            Ok(())
        });
        let ending = swipe.clone();
        let release = TypedEventHandler::<Controller, PointerEventArgs>::new(move |_, _| {
            if let Ok(mut gesture) = ending.lock() {
                *gesture = Swipe::default();
            }
            Ok(())
        });
        let tokens = [
            controller.PointerPressed(&sample)?,
            controller.PointerMoved(&sample)?,
            controller.PointerReleased(&release)?,
        ];
        let task = cx.spawn_in(window, async move |this, cx| {
            while let Some(open) = rx.recv().await {
                if this
                    .update_in(cx, |this, window, cx| {
                        if window.is_window_active() {
                            this.state.update(cx, |s, cx| {
                                if s.show_lyrics != open && (!open || s.current_track().is_some()) {
                                    s.show_lyrics = open;
                                    cx.notify();
                                }
                            });
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let pad = Self {
            controller,
            swipe,
            tokens,
            wanted: Default::default(),
            _task: task,
        };
        pad.activate(window.is_window_active(), cx);
        Ok(pad)
    }

    /// The WinRT call pumps window messages while it waits. Run it from a task,
    /// where GPUI doesn't hold its `App` borrow; otherwise those messages
    /// re-enter the window procedure and frames or input are dropped.
    pub(super) fn activate(&self, active: bool, cx: &mut Context<MonoApp>) {
        if let Ok(mut swipe) = self.swipe.lock() {
            *swipe = Swipe::default();
        }
        self.wanted.set(active);
        let (controller, wanted) = (self.controller.clone(), self.wanted.clone());
        cx.spawn(async move |_, _| set_enabled(&controller, wanted.get()))
            .detach();
    }
}

fn set_enabled(controller: &Controller, active: bool) {
    match controller
        .SetEnabled(active)
        .and_then(|_| controller.Enabled())
    {
        Ok(enabled) if enabled == active => {
            log::debug!("Playback touchpad gestures enabled={enabled}")
        }
        Ok(enabled) => log::warn!("Touchpad enabled={enabled}, expected {active}"),
        Err(err) => log::warn!("Could not update touchpad gestures: {err}"),
    }
}

impl Drop for PlaybackSwipe {
    fn drop(&mut self) {
        self.wanted.set(false);
        set_enabled(&self.controller, false);
        let [pressed, moved, released] = self.tokens;
        let _ = self.controller.RemovePointerPressed(pressed);
        let _ = self.controller.RemovePointerMoved(moved);
        let _ = self.controller.RemovePointerReleased(released);
    }
}

#[test]
fn vertical_swipe_locks_until_release() {
    let mut swipe = Swipe::default();
    assert_eq!(swipe.sample(1, 20., 80.), None);
    assert_eq!(swipe.sample(2, 20., 10.), None);
    assert_eq!(swipe.sample(1, 20., 70.), None);
    assert_eq!(swipe.sample(1, 22., 40.), Some(true));
    assert_eq!(swipe.sample(1, 20., 130.), None);
    let mut down = Swipe::default();
    down.sample(1, 20., 10.);
    assert_eq!(down.sample(1, 20., 55.), Some(false));
    let mut horizontal = Swipe::default();
    horizontal.sample(1, 0., 0.);
    assert_eq!(horizontal.sample(1, 50., 12.), None);
    assert_eq!(horizontal.sample(1, 50., 100.), None);
}
