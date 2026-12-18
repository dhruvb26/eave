//! The panel's audio section: the volume of every app that can be heard.
//!
//! Many apps can play at once, so they share a single row. Their icons sit
//! in an overlapping stack, and the name and slider beside it belong to the
//! app at the front. Clicking the stack brings the next app forward.

use audio::AudioApp;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Context, Entity, IntoElement, Pixels, Render,
    ScrollEvent, SharedString, Subscription, Window, div, ease_in_out, img, prelude::*, px,
};

use crate::{
    mixer::{MAX_VOLUME, Mixer},
    panel::{PANEL_PADDING, PANEL_RADIUS, PanelSection},
    slider::Slider,
    theme::{Motion, Radius, TextSize, Theme},
};

const ROW_HEIGHT: Pixels = px(36.0);
const ROW_PADDING: Pixels = px(8.0);
const ROW_GAP: Pixels = px(10.0);
const ICON_SIZE: Pixels = px(20.0);
const SLIDER_WIDTH: Pixels = px(132.0);
const PERCENT_WIDTH: Pixels = px(40.0);
/// How visible a muted app stays: faded, but still readable and clickable.
const MUTED_OPACITY: f32 = 0.35;

/// How far each icon in the stack sits to the right of the one in front.
const STACK_OFFSET: Pixels = px(9.0);
/// Icons behind the front one are dimmed, so the front one reads as the
/// app the controls belong to.
const STACK_BACK_OPACITY: f32 = 0.45;
const MAX_STACKED_ICONS: usize = 4;
/// How far the pointer scrolls over the stack to take the front app from
/// silent to full volume.
const SCROLL_DISTANCE_FOR_FULL_VOLUME: Pixels = px(300.0);
/// What one notch of a clicking scroll wheel counts as.
const SCROLL_LINE_HEIGHT: Pixels = px(16.0);

pub struct AudioSection {
    mixer: Entity<Mixer>,
    /// The settings key of the app whose controls are shown. The first app
    /// stands in while this names none of the apps playing.
    selected_app_key: Option<String>,
    _mixer_subscription: Subscription,
}

impl AudioSection {
    pub fn new(mixer: Entity<Mixer>, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| Self {
            _mixer_subscription: cx.observe(&mixer, |_, _, cx| cx.notify()),
            mixer,
            selected_app_key: None,
        })
    }

    /// Where in `apps` the app at the front of the stack is.
    fn front_index(&self, apps: &[AudioApp]) -> usize {
        apps.iter()
            .position(|app| self.selected_app_key.as_deref() == Some(app.settings_key().as_str()))
            .unwrap_or(0)
    }

    /// The apps' icons, overlapping, with the front app's on top at the left.
    fn render_stack(
        &self,
        apps: &[AudioApp],
        front_index: usize,
        mixer: &Mixer,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let front_app = apps[front_index].clone();
        let next_app_key = apps[(front_index + 1) % apps.len()].settings_key();
        let mixer_for_scroll = self.mixer.clone();
        let shown_count = apps.len().min(MAX_STACKED_ICONS);
        let hidden_count = apps.len() - shown_count;
        // Front first, then the rest in the order clicking brings them forward.
        let stacked_apps = apps[front_index..]
            .iter()
            .chain(&apps[..front_index])
            .take(shown_count)
            .enumerate()
            .collect::<Vec<_>>();

        div()
            .id("audio-stack")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.0))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected_app_key = Some(next_app_key.clone());
                cx.notify();
            }))
            .on_scroll(move |event: &ScrollEvent, _, cx| {
                let scrolled = event.delta.pixel_delta(SCROLL_LINE_HEIGHT).y;
                let change = scrolled / SCROLL_DISTANCE_FOR_FULL_VOLUME;
                mixer_for_scroll.update(cx, |mixer, cx| {
                    let volume = (mixer.volume(&front_app) + change).clamp(0.0, MAX_VOLUME);
                    mixer.set_volume(&front_app, volume, cx);
                });
            })
            .child(
                div()
                    .relative()
                    .flex_none()
                    .h(ICON_SIZE)
                    .w(ICON_SIZE + STACK_OFFSET * (shown_count - 1) as f32)
                    // Painted back to front, so the front app's icon ends up on top.
                    .children(stacked_apps.into_iter().rev().map(|(depth, app)| {
                        div()
                            .absolute()
                            .top_0()
                            .left(STACK_OFFSET * depth as f32)
                            .when(depth > 0, |icon| icon.opacity(STACK_BACK_OPACITY))
                            .child(render_icon(app, mixer))
                    })),
            )
            .when(hidden_count > 0, |stack| {
                stack.child(
                    div()
                        .text_size(TextSize::MICRO)
                        .text_color(Theme::text_muted())
                        .child(format!("+{hidden_count}")),
                )
            })
    }
}

fn render_icon(app: &AudioApp, mixer: &Mixer) -> impl IntoElement + use<> {
    match mixer.icon(app) {
        Some(icon) => img(icon).size(ICON_SIZE).flex_none().into_any_element(),
        None => div()
            .size(ICON_SIZE)
            .flex_none()
            .rounded(Radius::SMALL)
            .bg(Theme::surface_raised())
            .into_any_element(),
    }
}

impl PanelSection for AudioSection {
    fn height(&self, cx: &App) -> Pixels {
        if self.mixer.read(cx).apps().is_empty() {
            px(0.0)
        } else {
            ROW_HEIGHT
        }
    }

    fn title(&self) -> Option<SharedString> {
        Some("Audio".into())
    }

    fn is_active(&self, cx: &App) -> bool {
        let mixer = self.mixer.read(cx);
        mixer.apps().iter().any(|app| !mixer.is_muted(app))
    }
}

impl Render for AudioSection {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mixer = self.mixer.read(cx);
        let apps = mixer.apps();
        let section = div().flex().flex_col();
        if apps.is_empty() {
            return section;
        }
        let front_index = self.front_index(apps);
        // A lone app has nothing to cycle through, so its icon stays part
        // of the mute button.
        let stack = (apps.len() > 1).then(|| {
            self.render_stack(apps, front_index, mixer, cx)
                .into_any_element()
        });
        section.child(render_controls(
            &apps[front_index],
            stack,
            mixer,
            self.mixer.clone(),
        ))
    }
}

/// The controls for one app: its name, which mutes it, and its volume.
/// `stack` stands in for the app's own icon when several apps are playing.
fn render_controls(
    app: &AudioApp,
    stack: Option<AnyElement>,
    mixer: &Mixer,
    mixer_entity: Entity<Mixer>,
) -> impl IntoElement {
    let volume = mixer.volume(app);
    let is_muted = mixer.is_muted(app);
    let process_key = app.process_id.unsigned_abs();
    let app_for_slider = app.clone();
    let app_for_mute = app.clone();
    let mixer_for_mute = mixer_entity.clone();
    let own_icon = stack.is_none().then(|| render_icon(app, mixer));
    let (resting_opacity, previous_opacity) = if is_muted {
        (MUTED_OPACITY, 1.0)
    } else {
        (1.0, MUTED_OPACITY)
    };

    div()
        .h(ROW_HEIGHT)
        .flex()
        .flex_none()
        .items_center()
        .gap(ROW_GAP)
        .px(ROW_PADDING)
        // Concentric with the panel: its radius less the padding between them.
        .rounded(PANEL_RADIUS - PANEL_PADDING)
        .hover(|row| row.bg(Theme::hover()))
        .children(stack)
        .child(
            // The icon and name together are the mute button: the largest
            // target in the row that is not the slider.
            div()
                .id(("mute-toggle", process_key))
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(ROW_GAP)
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    mixer_for_mute.update(cx, |mixer, cx| {
                        mixer.set_muted(&app_for_mute, !is_muted, cx);
                    });
                })
                .children(own_icon)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(TextSize::LABEL)
                        .text_color(Theme::text())
                        .child(app.name.clone()),
                ),
        )
        .child(div().w(SLIDER_WIDTH).flex_none().child(
            Slider::new(("volume-slider", process_key), volume).on_change(move |volume, _, cx| {
                mixer_entity.update(cx, |mixer, cx| {
                    mixer.set_volume(&app_for_slider, volume, cx);
                });
            }),
        ))
        .child(
            div()
                .w(PERCENT_WIDTH)
                .flex_none()
                .flex()
                .justify_end()
                .text_size(TextSize::MICRO)
                .text_color(Theme::text_muted())
                .child(if is_muted {
                    "Muted".to_owned()
                } else {
                    format!("{}%", (volume * 100.0).round())
                }),
        )
        // The id changes with the mute state, which restarts the fade.
        .with_animation(
            (
                "row-mute-fade",
                u64::from(process_key) * 2 + u64::from(is_muted),
            ),
            Animation::new(Motion::STANDARD).with_easing(ease_in_out),
            move |row, progress| {
                row.opacity(previous_opacity + (resting_opacity - previous_opacity) * progress)
            },
        )
}
