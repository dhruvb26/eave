//! The panel's audio section: the volume of every app that can be heard.
//!
//! Many apps can play at once, so they share a single row. Their icons sit
//! in an overlapping stack, and the name and slider beside it belong to the
//! app at the front. Clicking the stack or the name brings the next app
//! forward; clicking the percentage mutes.

use audio::AudioApp;
use gpui::{
    Animation, AnimationExt as _, App, Context, Entity, IntoElement, Pixels, Render, ScrollEvent,
    SharedString, Subscription, Window, div, ease_in_out, img, prelude::*, px,
};

use crate::{
    mixer::{MAX_VOLUME, Mixer},
    panel::{Activity, PANEL_PADDING, PANEL_RADIUS, PanelSection},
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
    /// The process whose controls are shown. The first app stands in while
    /// this names none of the apps playing.
    selected_process_id: Option<i32>,
    /// The process and mute state of the last mute click. Only that change
    /// fades; bringing another app forward must not.
    faded_mute: Option<(i32, bool)>,
    _mixer_subscription: Subscription,
}

impl AudioSection {
    pub fn new(mixer: Entity<Mixer>, cx: &mut App) -> Entity<Self> {
        cx.new(|cx| Self {
            _mixer_subscription: cx.observe(&mixer, |_, _, cx| cx.notify()),
            mixer,
            selected_process_id: None,
            faded_mute: None,
        })
    }

    /// Where in `apps` the app at the front of the stack is.
    fn front_index(&self, apps: &[AudioApp]) -> usize {
        apps.iter()
            .position(|app| self.selected_process_id == Some(app.process_id))
            .unwrap_or(0)
    }

    /// The apps' icons, overlapping, with the front app's on top at the left.
    fn render_stack(
        apps: &[AudioApp],
        front_index: usize,
        mixer: &Mixer,
        theme: Theme,
    ) -> impl IntoElement {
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
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.0))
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
                            .child(render_icon(app, mixer, theme))
                    })),
            )
            .when(hidden_count > 0, |stack| {
                stack.child(
                    div()
                        .text_size(TextSize::MICRO)
                        .text_color(theme.text_muted)
                        .child(format!("+{hidden_count}")),
                )
            })
    }
}

fn render_icon(app: &AudioApp, mixer: &Mixer, theme: Theme) -> impl IntoElement + use<> {
    match mixer.icon(app) {
        Some(icon) => img(icon).size(ICON_SIZE).flex_none().into_any_element(),
        None => div()
            .size(ICON_SIZE)
            .flex_none()
            .rounded(Radius::SMALL)
            .bg(theme.surface_raised)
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

    fn activity(&self, cx: &App) -> Activity {
        let mixer = self.mixer.read(cx);
        let apps = mixer.apps();
        if apps.is_empty() {
            Activity::Quiet
        } else if apps.iter().all(|app| mixer.is_muted(app)) {
            Activity::Muted
        } else {
            Activity::Playing
        }
    }
}

impl Render for AudioSection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(window);
        let mixer = self.mixer.read(cx);
        let apps = mixer.apps();
        let section = div().flex().flex_col();
        if apps.is_empty() {
            return section.into_any_element();
        }
        let front_index = self.front_index(apps);
        let app = apps[front_index].clone();
        let next_process_id = apps[(front_index + 1) % apps.len()].process_id;
        let has_several_apps = apps.len() > 1;
        let volume = mixer.volume(&app);
        let is_muted = mixer.is_muted(&app);
        let process_id = app.process_id;
        let process_key = process_id.unsigned_abs();
        let resting_opacity = if is_muted { MUTED_OPACITY } else { 1.0 };
        let fades = self.faded_mute == Some((process_id, is_muted));
        let previous_opacity = if is_muted { 1.0 } else { MUTED_OPACITY };

        let icons = if has_several_apps {
            Self::render_stack(apps, front_index, mixer, theme).into_any_element()
        } else {
            render_icon(&app, mixer, theme).into_any_element()
        };
        let mixer_for_scroll = self.mixer.clone();
        let mixer_for_slider = self.mixer.clone();
        let app_for_scroll = app.clone();
        let app_for_slider = app.clone();
        let app_for_mute = app.clone();

        let row = div()
            .h(ROW_HEIGHT)
            .flex()
            .flex_none()
            .items_center()
            .gap(ROW_GAP)
            .px(ROW_PADDING)
            // Concentric with the panel: its radius less the padding between them.
            .rounded(PANEL_RADIUS - PANEL_PADDING)
            .hover(move |row| row.bg(theme.hover))
            .child(
                // Icons and name are one target, so bringing the next app
                // forward does not need a precise click on a small icon.
                div()
                    .id("audio-app-switcher")
                    .h_full()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(ROW_GAP)
                    .when(has_several_apps, |switcher| {
                        switcher
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.selected_process_id = Some(next_process_id);
                                this.faded_mute = None;
                                cx.notify();
                            }))
                    })
                    .on_scroll(move |event: &ScrollEvent, _, cx| {
                        let scrolled = event.delta.pixel_delta(SCROLL_LINE_HEIGHT).y;
                        let change = scrolled / SCROLL_DISTANCE_FOR_FULL_VOLUME;
                        mixer_for_scroll.update(cx, |mixer, cx| {
                            let volume =
                                (mixer.volume(&app_for_scroll) + change).clamp(0.0, MAX_VOLUME);
                            mixer.set_volume(&app_for_scroll, volume, cx);
                        });
                    })
                    .child(icons)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(TextSize::LABEL)
                            .text_color(theme.text)
                            .child(app.name),
                    ),
            )
            .child(div().w(SLIDER_WIDTH).flex_none().child(
                Slider::new(("volume-slider", process_key), volume).on_change(
                    move |volume, _, cx| {
                        mixer_for_slider.update(cx, |mixer, cx| {
                            mixer.set_volume(&app_for_slider, volume, cx);
                        });
                    },
                ),
            ))
            .child(
                div()
                    .id(("mute-toggle", process_key))
                    .h_full()
                    .w(PERCENT_WIDTH)
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .cursor_pointer()
                    .text_size(TextSize::MICRO)
                    .text_color(theme.text_muted)
                    .hover(move |label| label.text_color(theme.text))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.faded_mute = Some((process_id, !is_muted));
                        this.mixer.update(cx, |mixer, cx| {
                            mixer.set_muted(&app_for_mute, !is_muted, cx);
                        });
                    }))
                    .child(if is_muted {
                        "Muted".to_owned()
                    } else {
                        format!("{}%", (volume * 100.0).round())
                    }),
            );

        let row = if fades {
            // The id changes with the mute state, which restarts the fade.
            row.with_animation(
                (
                    "row-mute-fade",
                    u64::from(process_key) * 2 + u64::from(is_muted),
                ),
                Animation::new(Motion::STANDARD).with_easing(ease_in_out),
                move |row, progress| {
                    row.opacity(previous_opacity + (resting_opacity - previous_opacity) * progress)
                },
            )
            .into_any_element()
        } else {
            row.opacity(resting_opacity).into_any_element()
        };
        section.child(row).into_any_element()
    }
}
