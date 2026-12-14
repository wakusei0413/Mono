//! Smooth mouse-wheel scrolling.
//!
//! A mouse wheel reports discrete notches (`ScrollDelta::Lines`), which GPUI
//! applies instantly, so scrolling looks steppy. Touchpads report precise
//! pixel deltas and already feel right, so they are left untouched.
//!
//! Wheel notches are intercepted at the window root (capture phase), added to
//! a "remaining distance", and replayed as small pixel deltas over the next
//! frames with exponential decay. Because the replay goes through normal event
//! dispatch, every scroll container (lists, gpui-kit components, lyrics) gets
//! it for free. Direction is unchanged; distance per notch is tunable
//! (`scroll_wheel_distance` in `Settings::theme`).

use crate::theme::ThemeExt as _;
use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::*;

use crate::theme::MonoTheme;
use crate::ui::motion::{FrameClock, exponential_smooth, reduced_motion};

#[derive(Default)]
struct Inner {
    /// Pixels still to scroll (same sign convention as `ScrollDelta`).
    remaining: Point<f32>,
    position: Point<Pixels>,
    modifiers: Modifiers,
    clock: FrameClock,
    running: bool,
    /// True while we dispatch our own synthetic events.
    replaying: bool,
}

#[derive(Clone, Default)]
pub struct SmoothScroll(Rc<RefCell<Inner>>);

impl SmoothScroll {
    /// An invisible element that installs the wheel interceptor. Render it
    /// once, anywhere in the window.
    pub fn interceptor(&self) -> impl IntoElement {
        let this = self.clone();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let this = this.clone();
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        this.on_wheel(event, window, cx);
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    fn on_wheel(&self, event: &ScrollEvent, window: &mut Window, cx: &mut App) {
        let ScrollDelta::Lines(lines) = event.delta else {
            return; // precise (touchpad) or synthetic pixel deltas pass through
        };
        if reduced_motion()
            || event.source != ScrollSource::Pointer
            || MonoTheme::get(cx).scroll_smoothness <= 0.0
        {
            return;
        }
        let mut s = self.0.borrow_mut();
        if s.replaying {
            return;
        }
        cx.stop_propagation();

        let line =
            window.line_height().as_f32() * MonoTheme::get(cx).scroll_wheel_distance.max(0.1);
        let add = point(lines.x * line, lines.y * line);
        // Reversing direction cancels the leftover glide instead of fighting it.
        if add.y != 0.0 && add.y.signum() != s.remaining.y.signum() {
            s.remaining.y = 0.0;
        }
        if add.x != 0.0 && add.x.signum() != s.remaining.x.signum() {
            s.remaining.x = 0.0;
        }
        s.remaining += add;
        s.position = event.position;
        s.modifiers = event.modifiers;
        if !s.running {
            s.running = true;
            s.clock.reset();
            drop(s);
            self.schedule(window);
        }
    }

    fn schedule(&self, window: &mut Window) {
        let this = self.clone();
        window.on_next_frame(move |window, cx| this.step(window, cx));
    }

    fn step(&self, window: &mut Window, cx: &mut App) {
        let tau = MonoTheme::get(cx).scroll_smoothness.max(0.001);
        let (delta, position, modifiers, done) = {
            let mut s = self.0.borrow_mut();
            let dt = s.clock.tick();
            // Exponential approach with the real delta time: identical glide
            // at 60, 120 or 240 Hz, with no fixed per-frame increment.
            let mut d = point(
                s.remaining.x - exponential_smooth(s.remaining.x, 0.0, 1.0 / tau, dt),
                s.remaining.y - exponential_smooth(s.remaining.y, 0.0, 1.0 / tau, dt),
            );
            let left = point(s.remaining.x - d.x, s.remaining.y - d.y);
            let done = left.x.abs() < 0.5 && left.y.abs() < 0.5;
            if done {
                d = s.remaining;
                s.remaining = Point::default();
                s.running = false;
            } else {
                s.remaining = left;
            }
            (d, s.position, s.modifiers, done)
        };

        if delta.x != 0.0 || delta.y != 0.0 {
            self.0.borrow_mut().replaying = true;
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(delta.x), px(delta.y))),
                    modifiers,
                    touch_phase: TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                }),
                cx,
            );
            self.0.borrow_mut().replaying = false;
        }
        if !done {
            self.schedule(window);
        }
    }
}
