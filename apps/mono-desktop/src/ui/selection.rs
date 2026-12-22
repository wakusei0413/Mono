//! Shared moving highlight for navigation and segmented controls.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Selectable as _};
use gpui_kit::*;
use gpui_motion::{MotionState, Spring, Transition};

use super::motion::{SPRING_SILK, advance_spring, reduced_motion};
use super::widgets::{blend, sz};

pub(super) trait AnimatedButtonExt {
    fn animated_selection(self, selected: bool, cx: &App) -> AnimatedButton;
}

impl AnimatedButtonExt for Button {
    fn animated_selection(mut self, selected: bool, cx: &App) -> AnimatedButton {
        let id = self
            .interactivity()
            .element_id
            .clone()
            .expect("choice button has an ID");
        let theme = cx.theme();
        AnimatedButton {
            button: self.outline().selected(selected).toggled(selected),
            id,
            selected,
            accent: theme.primary,
            accent_text: theme.primary_foreground,
            foreground: theme.foreground,
            border: theme.border,
        }
    }
}

#[derive(IntoElement)]
pub(super) struct AnimatedButton {
    button: Button,
    id: ElementId,
    selected: bool,
    accent: Hsla,
    accent_text: Hsla,
    foreground: Hsla,
    border: Hsla,
}

impl AnimatedButton {
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.button = self.button.on_click(handler);
        self
    }
}

impl RenderOnce for AnimatedButton {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.button.with_spring(
            self.id,
            SpringAnimation::new(SPRING_SILK).to(f32::from(self.selected)),
            move |button, t| {
                let t = t.clamp(0., 1.);
                button
                    .bg(self.accent.opacity(t))
                    .border_color(blend(self.border, self.accent, t))
                    .text_color(blend(self.foreground, self.accent_text, t))
            },
        )
    }
}

#[derive(Clone, Default)]
pub(super) struct Selection(Rc<Cell<Option<Bounds<Pixels>>>>);

#[derive(Clone, Copy)]
pub(super) enum Marker {
    Underline,
    #[allow(dead_code)]
    Pill,
    Rounded(Pixels),
}

impl Selection {
    /// Insert in the selected item's relative container.
    pub fn target(&self) -> impl IntoElement + use<> {
        let target = self.0.clone();
        canvas(
            move |bounds, _, _| target.set(Some(bounds)),
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// Insert before the group's item children to paint behind their content.
    pub fn indicator(&self, id: &'static str, marker: Marker, color: Hsla) -> Indicator {
        Indicator {
            id,
            target: self.0.clone(),
            marker,
            color,
        }
    }
}

#[derive(IntoElement)]
pub(super) struct Indicator {
    id: &'static str,
    target: Rc<Cell<Option<Bounds<Pixels>>>>,
    marker: Marker,
    color: Hsla,
}

struct IndicatorMotion {
    state: MotionState,
    target: [f32; 5],
    transition: Transition,
}

impl RenderOnce for Indicator {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let motion = window
            .use_keyed_state(self.id, cx, |_, _| {
                Rc::new(RefCell::new(None::<IndicatorMotion>))
            })
            .read(cx)
            .clone();

        canvas(
            |_, _, _| {},
            move |group, _, window, _| {
                let mut motion = motion.borrow_mut();
                let target = self.target.take().map(|item| {
                    let bounds = match self.marker {
                        Marker::Underline => Bounds::new(
                            point(item.center().x - sz(10.), item.bottom() - sz(3.)),
                            size(sz(20.), sz(3.)),
                        ),
                        Marker::Pill | Marker::Rounded(_) => item,
                    };
                    [
                        (bounds.origin.x - group.origin.x).as_f32(),
                        (bounds.origin.y - group.origin.y).as_f32(),
                        bounds.size.width.as_f32(),
                        bounds.size.height.as_f32(),
                        1.,
                    ]
                });
                if motion.is_none()
                    && let Some(target) = target
                {
                    *motion = Some(IndicatorMotion {
                        state: MotionState::new(&target, &target),
                        target,
                        transition: Spring::new(900., 60.).rest(0.008, 0.045).into(),
                    });
                }
                let Some(motion) = motion.as_mut() else {
                    return;
                };
                if let Some(target) = target {
                    motion.target = target;
                } else {
                    motion.target[4] = 0.;
                }
                advance_spring(
                    &mut motion.state,
                    &motion.transition,
                    &motion.target,
                    Instant::now(),
                    reduced_motion(),
                );
                if !motion.state.settled() {
                    window.request_animation_frame();
                }
                let [x, y, w, h, opacity] = motion.state.current() else {
                    unreachable!()
                };
                if *opacity <= 0. {
                    return;
                }
                let bounds = Bounds::new(
                    group.origin + point(px(*x), px(*y)),
                    size(px(w.max(0.)), px(h.max(0.))),
                );
                let mut shape = fill(bounds, self.color.opacity(opacity.clamp(0., 1.)));
                let corner = match self.marker {
                    Marker::Rounded(r) => r,
                    Marker::Underline | Marker::Pill => px(w.min(*h).max(0.) * 0.5),
                };
                shape.corner_radii = Corners::all(corner);
                window.paint_quad(shape);
            },
        )
        .absolute()
        .inset_0()
    }
}
