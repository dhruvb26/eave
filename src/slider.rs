//! A horizontal slider drawn in the style of the system's.

use std::rc::Rc;

use gpui::{
    App, Bounds, DispatchPhase, ElementId, HitboxBehavior, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, RenderOnce, ScrollDelta, ScrollEvent,
    Window, canvas, fill, point, prelude::*, px, size,
};

use crate::theme::Theme;

const SLIDER_HEIGHT: Pixels = px(20.0);
const SLIDER_TRACK_HEIGHT: Pixels = px(4.0);
/// The thumb is a vertical bar: narrow, so it marks an exact spot on the track.
const SLIDER_THUMB_WIDTH: Pixels = px(6.0);
const SLIDER_THUMB_HEIGHT: Pixels = px(16.0);
/// How far from the thumb's center a press still grabs it rather than jumping
/// the value to the pointer. Wider than the bar, which is too thin to aim at.
const SLIDER_THUMB_GRAB_REACH: Pixels = px(10.0);
const SLIDER_THUMB_BORDER_WIDTH: Pixels = px(0.5);
/// Fraction of the track covered by one line of a stepped scroll wheel.
const SLIDER_SCROLL_LINE_STEP: f32 = 0.02;

type SliderChangeHandler = Rc<dyn Fn(f32, &mut Window, &mut App)>;

#[derive(Default)]
struct SliderState {
    /// While dragging, how far from the thumb's center the pointer grabbed it.
    grab_offset: Option<Pixels>,
}

/// A horizontal slider over `0.0..=1.0` that fills the width of its parent.
///
/// The slider does not own its value: it reports the value the user asked for
/// through `on_change` and draws whatever value it is next rendered with.
#[derive(IntoElement)]
pub struct Slider {
    id: ElementId,
    value: f32,
    on_change: Option<SliderChangeHandler>,
}

impl Slider {
    pub fn new(id: impl Into<ElementId>, value: f32) -> Self {
        Self {
            id: id.into(),
            value: value.clamp(0.0, 1.0),
            on_change: None,
        }
    }

    pub fn on_change(mut self, on_change: impl Fn(f32, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(on_change));
        self
    }
}

/// Maps between slider values and thumb positions for one painted frame.
#[derive(Clone, Copy)]
struct SliderTrack {
    bounds: Bounds<Pixels>,
}

impl SliderTrack {
    /// The thumb stays fully inside the bounds, so it travels less than their width.
    fn travel(&self) -> Pixels {
        (self.bounds.size.width - SLIDER_THUMB_WIDTH).max(px(1.0))
    }

    fn thumb_center(&self, value: f32) -> Pixels {
        self.bounds.left() + SLIDER_THUMB_WIDTH / 2.0 + self.travel() * value
    }

    fn value_at(&self, thumb_center: Pixels) -> f32 {
        ((thumb_center - self.bounds.left() - SLIDER_THUMB_WIDTH / 2.0) / self.travel())
            .clamp(0.0, 1.0)
    }
}

impl RenderOnce for Slider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id, cx, |_, _| SliderState::default());
        let value = self.value;
        let on_change = self.on_change;

        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds, hitbox, window, cx| {
                let track = SliderTrack { bounds };
                let is_dragging = state.read(cx).grab_offset.is_some();
                if is_dragging {
                    // Hitbox ids change every frame, so the capture taken on
                    // mouse down has to be renewed for the hitbox of this frame.
                    window.capture_pointer(hitbox.id);
                }

                let center_y = bounds.center().y;
                let thumb_center = track.thumb_center(value);
                let track_bounds = Bounds::new(
                    point(bounds.left(), center_y - SLIDER_TRACK_HEIGHT / 2.0),
                    size(bounds.size.width, SLIDER_TRACK_HEIGHT),
                );
                let fill_bounds = Bounds::new(
                    track_bounds.origin,
                    size(thumb_center - bounds.left(), SLIDER_TRACK_HEIGHT),
                );
                let thumb_bounds = Bounds::new(
                    point(
                        thumb_center - SLIDER_THUMB_WIDTH / 2.0,
                        center_y - SLIDER_THUMB_HEIGHT / 2.0,
                    ),
                    size(SLIDER_THUMB_WIDTH, SLIDER_THUMB_HEIGHT),
                );
                // As in the system slider, the knob keeps its size and only
                // darkens while it is held.
                let thumb_color = if is_dragging {
                    Theme::slider_thumb_pressed()
                } else {
                    Theme::slider_thumb()
                };
                window.paint_quad(
                    fill(track_bounds, Theme::slider_track())
                        .corner_radii(SLIDER_TRACK_HEIGHT / 2.0),
                );
                window.paint_quad(
                    fill(fill_bounds, Theme::accent()).corner_radii(SLIDER_TRACK_HEIGHT / 2.0),
                );
                window.paint_quad(
                    fill(thumb_bounds, thumb_color)
                        .corner_radii(SLIDER_THUMB_WIDTH / 2.0)
                        .border_widths(SLIDER_THUMB_BORDER_WIDTH)
                        .border_color(Theme::slider_thumb_border()),
                );

                let Some(on_change) = on_change else {
                    return;
                };

                window.on_mouse_event({
                    let state = state.clone();
                    let on_change = on_change.clone();
                    let hitbox = hitbox.clone();
                    move |event: &MouseDownEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble
                            || event.button != MouseButton::Left
                            || !hitbox.is_hovered(window)
                        {
                            return;
                        }
                        let offset_from_thumb = event.position.x - thumb_center;
                        // Grabbing the thumb keeps it under the pointer where it was
                        // grabbed; pressing elsewhere on the track brings it there.
                        let grab_offset = if offset_from_thumb.abs() <= SLIDER_THUMB_GRAB_REACH {
                            offset_from_thumb
                        } else {
                            on_change(track.value_at(event.position.x), window, cx);
                            px(0.0)
                        };
                        state.update(cx, |state, cx| {
                            state.grab_offset = Some(grab_offset);
                            cx.notify();
                        });
                        window.capture_pointer(hitbox.id);
                        cx.stop_propagation();
                    }
                });

                window.on_mouse_event({
                    let state = state.clone();
                    let on_change = on_change.clone();
                    move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble {
                            return;
                        }
                        let Some(grab_offset) = state.read(cx).grab_offset else {
                            return;
                        };
                        if event.pressed_button != Some(MouseButton::Left) {
                            // The button was released where the window could not see it.
                            end_slider_drag(&state, window, cx);
                            return;
                        }
                        let requested = track.value_at(event.position.x - grab_offset);
                        if requested != value {
                            on_change(requested, window, cx);
                        }
                    }
                });

                window.on_mouse_event({
                    let state = state.clone();
                    move |event: &MouseUpEvent, phase, window, cx| {
                        if phase == DispatchPhase::Bubble
                            && event.button == MouseButton::Left
                            && state.read(cx).grab_offset.is_some()
                        {
                            end_slider_drag(&state, window, cx);
                        }
                    }
                });

                window.on_mouse_event({
                    move |event: &ScrollEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble || !hitbox.should_handle_scroll(window) {
                            return;
                        }
                        // Scrolling up or right raises the value, like dragging the thumb.
                        let change = match event.delta {
                            ScrollDelta::Pixels(delta) => (delta.x - delta.y) / track.travel(),
                            ScrollDelta::Lines(delta) => {
                                (delta.x - delta.y) * SLIDER_SCROLL_LINE_STEP
                            }
                        };
                        let requested = (value + change).clamp(0.0, 1.0);
                        if requested != value {
                            on_change(requested, window, cx);
                        }
                        cx.stop_propagation();
                    }
                });
            },
        )
        .w_full()
        .h(SLIDER_HEIGHT)
    }
}

fn end_slider_drag(state: &gpui::Entity<SliderState>, window: &mut Window, cx: &mut App) {
    state.update(cx, |state, cx| {
        state.grab_offset = None;
        cx.notify();
    });
    window.release_pointer();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track() -> SliderTrack {
        SliderTrack {
            bounds: Bounds::new(point(px(40.0), px(0.0)), size(px(112.0), SLIDER_HEIGHT)),
        }
    }

    #[test]
    fn thumb_stays_inside_the_bounds() {
        let track = track();
        assert_eq!(track.thumb_center(0.0), px(40.0) + SLIDER_THUMB_WIDTH / 2.0);
        assert_eq!(
            track.thumb_center(1.0),
            px(152.0) - SLIDER_THUMB_WIDTH / 2.0
        );
    }

    #[test]
    fn value_follows_the_thumb_and_is_clamped() {
        let track = track();
        for value in [0.0, 0.25, 0.5, 1.0] {
            assert!((track.value_at(track.thumb_center(value)) - value).abs() < 1e-5);
        }
        assert_eq!(track.value_at(px(-500.0)), 0.0);
        assert_eq!(track.value_at(px(500.0)), 1.0);
    }
}
