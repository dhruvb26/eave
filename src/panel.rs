//! The panel and the notch that summons it.
//!
//! The notch itself shows nothing: resting the pointer on it opens a rounded
//! panel that floats just beneath. Both live in one window pinned to the top
//! of the screen. The window is the size of the notch while the panel is
//! closed, so that it takes no clicks meant for the menu bar or the apps
//! below, and grows once to hold the panel when it opens.
//!
//! The panel knows nothing about what it shows: it stacks [`PanelSection`]s.
//! A small bot sits to its left, with no backing.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationExt as _, AnyView, App, Context, Entity, Image, ImageFormat, IntoElement,
    Pixels, Point, Render, SharedString, Size, SpringConfig, SpringState, Subscription, Task,
    Window, div, ease_in_out, img, prelude::*, px, size,
};

use crate::{
    notch_window::{self, GlassBackdrop, NotchGeometry},
    theme::{Motion, TextSize, Theme},
};

const PANEL_WIDTH: Pixels = px(360.0);
pub const PANEL_RADIUS: Pixels = px(24.0);
pub const PANEL_PADDING: Pixels = px(8.0);
/// The room a hairline between two sections takes, the space around it included.
const SECTION_DIVIDER_HEIGHT: Pixels = px(9.0);
const SECTION_TITLE_HEIGHT: Pixels = px(22.0);
/// Lines a section's title up with the content of the rows beneath it.
const SECTION_TITLE_INSET: Pixels = px(8.0);
/// Space between the bottom of the notch and the top of the panel.
const PANEL_GAP: Pixels = px(8.0);
/// Clear space kept between the panel and the edges of its window.
const PANEL_MARGIN: Pixels = px(8.0);
/// How far above its resting place the panel starts while it fades in.
const PANEL_RISE: Pixels = px(8.0);
/// The bot is centered in a square this size, as tall as a one-row panel.
const AVATAR_AREA_SIZE: Pixels = px(52.0);
const AVATAR_SIZE: Pixels = px(40.0);
const AVATAR_GAP: Pixels = px(8.0);
/// How brightly the bot's eyes glow while no section is active.
const AVATAR_RESTING_GLOW: f32 = 0.55;
/// One display frame at 60 Hz, so the panel starts closing within a frame of
/// the pointer leaving.
const POINTER_WATCH_INTERVAL: Duration = Duration::from_millis(16);
/// How far outside the panel the pointer may stray before the panel closes,
/// so that overshooting an edge by a hair does not dismiss it.
const POINTER_SLOP: Pixels = px(6.0);
/// The top row of the screen reports a position a hair above the top edge.
const TOP_EDGE_TOLERANCE: Pixels = px(1.0);

/// The panel's reveal runs from 0 (closed) to this (open). Springs settle by
/// distance, so the scale sets how close to done counts as done.
const REVEAL_OPEN: f32 = 100.0;
const REVEAL_REST_DISTANCE: f32 = 0.5;
/// A frame that took longer than this is treated as this long, so that a stall
/// shows as a pause in the motion rather than a jump.
const MAX_FRAME_DURATION: Duration = Duration::from_millis(50);

/// One part of the panel, such as the audio controls. Sections are stacked
/// top to bottom with a hairline between them.
pub trait PanelSection: Render {
    /// The panel sizes its window before it draws, so a section has to know
    /// its height without being laid out. It must notify when this changes.
    ///
    /// A section with nothing to show reports no height, and the panel then
    /// leaves it out altogether rather than showing it empty.
    fn height(&self, cx: &App) -> Pixels;

    /// A short label shown above the section, for one that needs naming.
    fn title(&self) -> Option<SharedString> {
        None
    }

    /// Whether the section has something going on right now.
    fn is_active(&self, _cx: &App) -> bool {
        false
    }
}

struct Section {
    view: AnyView,
    title: Option<SharedString>,
    height: Box<dyn Fn(&App) -> Pixels>,
    is_active: Box<dyn Fn(&App) -> bool>,
    _subscription: Subscription,
}

pub struct NotchView {
    geometry: NotchGeometry,
    sections: Vec<Section>,
    is_open: bool,
    reveal: SpringState,
    last_frame_at: Option<Instant>,
    /// The window size last asked of AppKit.
    window_size: Size<Pixels>,
    pointer_watch_task: Option<Task<()>>,
    /// The frosted glass the panel sits on. `None` if it could not be set up,
    /// in which case the panel is drawn solid.
    glass: Option<GlassBackdrop>,
    avatar_idle: Arc<Image>,
    avatar_active: Arc<Image>,
    is_avatar_active: bool,
    /// Whether the bot changed state while the panel was open, in which case
    /// it fades between its two looks rather than appearing in the new one.
    has_avatar_changed: bool,
}

impl NotchView {
    pub fn new(geometry: NotchGeometry, window: &mut Window) -> Self {
        let glass = match GlassBackdrop::attach(window) {
            Ok(glass) => Some(glass),
            Err(error) => {
                log::error!("panel will be drawn without glass: {error:#}");
                None
            }
        };
        let avatar_image = |svg: &[u8]| Arc::new(Image::from_bytes(ImageFormat::Svg, svg.to_vec()));
        Self {
            geometry,
            sections: Vec::new(),
            is_open: false,
            reveal: SpringState {
                position: 0.0,
                velocity: 0.0,
            },
            last_frame_at: None,
            window_size: geometry.collapsed_size,
            pointer_watch_task: None,
            glass,
            avatar_idle: avatar_image(include_bytes!("../assets/avatar_idle.svg")),
            avatar_active: avatar_image(include_bytes!("../assets/avatar_active.svg")),
            is_avatar_active: false,
            has_avatar_changed: false,
        }
    }

    /// Sections are shown in the order they are added, top to bottom.
    pub fn add_section<S: PanelSection>(&mut self, section: Entity<S>, cx: &mut Context<Self>) {
        let subscription = cx.observe(&section, |_, _, cx| cx.notify());
        let section_for_height = section.clone();
        let section_for_activity = section.clone();
        self.sections.push(Section {
            title: section.read(cx).title(),
            view: section.into(),
            height: Box::new(move |cx| section_for_height.read(cx).height(cx)),
            is_active: Box::new(move |cx| section_for_activity.read(cx).is_active(cx)),
            _subscription: subscription,
        });
        cx.notify();
    }

    fn notch_size(&self) -> Size<Pixels> {
        self.geometry.collapsed_size
    }

    /// The sections that have something to show, each with its height.
    fn visible_sections<'a>(
        &'a self,
        cx: &'a App,
    ) -> impl Iterator<Item = (&'a Section, Pixels)> + 'a {
        self.sections
            .iter()
            .map(|section| (section, (section.height)(cx)))
            .filter(|(_, height)| *height > px(0.0))
    }

    fn panel_height(&self, cx: &App) -> Pixels {
        let mut height = PANEL_PADDING * 2.0;
        for (index, (section, section_height)) in self.visible_sections(cx).enumerate() {
            if index > 0 {
                height += SECTION_DIVIDER_HEIGHT;
            }
            if section.title.is_some() {
                height += SECTION_TITLE_HEIGHT;
            }
            height += section_height;
        }
        height
    }

    /// Distance from the top of the screen to the top of the panel.
    fn panel_top(&self) -> Pixels {
        self.notch_size().height + PANEL_GAP
    }

    /// The panel drops into place as it opens.
    fn panel_top_at(&self, openness: f32) -> Pixels {
        self.panel_top() - PANEL_RISE * (1.0 - openness)
    }

    /// Keeps the glass under the panel as the panel moves, fades and resizes.
    fn place_glass(&self, openness: f32, cx: &App) {
        let Some(glass) = &self.glass else {
            return;
        };
        if openness > 0.0 {
            glass.show(
                self.panel_top_at(openness),
                size(PANEL_WIDTH, self.panel_height(cx)),
                PANEL_RADIUS,
                openness,
            );
        } else {
            glass.hide();
        }
    }

    fn update_avatar(&mut self, cx: &App) {
        let is_active = self.sections.iter().any(|section| (section.is_active)(cx));
        if is_active != self.is_avatar_active {
            self.is_avatar_active = is_active;
            self.has_avatar_changed = self.is_open;
        }
    }

    fn spring(&self) -> (SpringConfig, f32) {
        if self.is_open {
            (Motion::SPRING_EXPAND, REVEAL_OPEN)
        } else {
            (Motion::SPRING_COLLAPSE, 0.0)
        }
    }

    fn is_at_rest(&self) -> bool {
        let (config, target) = self.spring();
        config.is_settled(self.reveal, target, REVEAL_REST_DISTANCE)
    }

    /// Moves the reveal one frame toward its target and keeps frames coming
    /// until it gets there.
    fn advance_animation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (config, target) = self.spring();
        if !cx.reduce_motion() {
            let now = Instant::now();
            let elapsed = self
                .last_frame_at
                .map_or(Duration::ZERO, |last_frame_at| now - last_frame_at)
                .min(MAX_FRAME_DURATION);
            self.reveal = config.step(self.reveal, target, elapsed.as_secs_f32());
            self.last_frame_at = Some(now);
        }
        if cx.reduce_motion() || self.is_at_rest() {
            self.reveal = SpringState {
                position: target,
                velocity: 0.0,
            };
            if self.last_frame_at.take().is_some() {
                log::debug!("panel settled, open: {}", self.is_open);
            }
        } else {
            window.request_animation_frame();
        }
        self.fit_window(window, cx);
    }

    /// Sizes the window to the notch while the panel is closed and to the
    /// notch plus the panel for as long as the panel is open or moving.
    fn fit_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let window_size = if !self.is_open && self.is_at_rest() {
            self.notch_size()
        } else {
            // The panel stays centered under the notch, so the room made for
            // the bot on the left is matched on the right.
            size(
                PANEL_WIDTH + (AVATAR_AREA_SIZE + AVATAR_GAP + PANEL_MARGIN) * 2.0,
                self.panel_top() + self.panel_height(cx) + PANEL_MARGIN,
            )
        };
        if window_size == self.window_size {
            return;
        }
        self.window_size = window_size;
        if let Err(error) = notch_window::resize_at_notch(window, window_size, cx) {
            log::error!("failed to resize notch panel: {error:#}");
        }
    }

    /// Opens the panel the moment the pointer lands on the notch, then watches
    /// the pointer to close the panel the moment it leaves.
    fn pointer_entered(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_open
            || !self
                .pointer_offset(window)
                .is_some_and(|pointer| self.is_over_notch(pointer))
        {
            return;
        }
        self.set_open(true, cx);
        self.pointer_watch_task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(POINTER_WATCH_INTERVAL).await;
                let is_still_open = this.update_in(cx, |this, window, cx| {
                    // A slider drag that wanders off the panel must not close it.
                    let is_held = window.captured_hitbox().is_some()
                        || this.pointer_offset(window).is_some_and(|pointer| {
                            this.is_over_notch(pointer) || this.is_over_panel(pointer, cx)
                        });
                    if !is_held {
                        this.set_open(false, cx);
                    }
                    is_held
                });
                if !matches!(is_still_open, Ok(true)) {
                    break;
                }
            }
        }));
    }

    /// The pointer's offset from the top center of the screen, `y` downward.
    fn pointer_offset(&self, window: &Window) -> Option<Point<Pixels>> {
        match notch_window::pointer_offset_from_top_center(window) {
            Ok(pointer) => Some(pointer),
            Err(error) => {
                log::error!("failed to locate pointer: {error:#}");
                None
            }
        }
    }

    /// Includes the gap beneath the notch, which the pointer has to cross to
    /// reach the panel.
    fn is_over_notch(&self, pointer: Point<Pixels>) -> bool {
        pointer.x.abs() <= self.notch_size().width / 2.0
            && pointer.y >= -TOP_EDGE_TOLERANCE
            && pointer.y <= self.panel_top()
    }

    fn is_over_panel(&self, pointer: Point<Pixels>, cx: &App) -> bool {
        let top = self.panel_top();
        // The bot counts as part of the panel.
        let left = -PANEL_WIDTH / 2.0 - AVATAR_GAP - AVATAR_AREA_SIZE;
        pointer.x >= left - POINTER_SLOP
            && pointer.x <= PANEL_WIDTH / 2.0 + POINTER_SLOP
            && pointer.y >= top - POINTER_SLOP
            && pointer.y <= top + self.panel_height(cx) + POINTER_SLOP
    }

    fn set_open(&mut self, is_open: bool, cx: &mut Context<Self>) {
        if self.is_open != is_open {
            log::debug!("panel open: {is_open}");
            self.is_open = is_open;
            if !is_open {
                self.has_avatar_changed = false;
            }
            cx.notify();
        }
    }

    fn render_panel(&self, openness: f32, cx: &App) -> impl IntoElement {
        div()
            .absolute()
            .top(self.panel_top_at(openness))
            .left(PANEL_MARGIN + AVATAR_AREA_SIZE + AVATAR_GAP)
            .w(PANEL_WIDTH)
            .flex()
            .flex_col()
            .p(PANEL_PADDING)
            .rounded(PANEL_RADIUS)
            .border_1()
            .border_color(Theme::border())
            .bg(if self.glass.is_some() {
                Theme::glass_tint()
            } else {
                Theme::surface()
            })
            .opacity(openness.clamp(0.0, 1.0))
            .children(
                self.visible_sections(cx)
                    .enumerate()
                    .flat_map(|(index, (section, _))| {
                        let divider = (index > 0).then(|| {
                            div()
                                .h(SECTION_DIVIDER_HEIGHT)
                                .flex()
                                .flex_none()
                                .items_center()
                                .child(div().h(px(1.0)).w_full().bg(Theme::border()))
                                .into_any_element()
                        });
                        let title = section.title.clone().map(|title| {
                            div()
                                .h(SECTION_TITLE_HEIGHT)
                                .px(SECTION_TITLE_INSET)
                                .flex()
                                .flex_none()
                                .items_center()
                                .text_size(TextSize::MICRO)
                                .text_color(Theme::text_muted())
                                .child(title)
                                .into_any_element()
                        });
                        divider
                            .into_iter()
                            .chain(title)
                            .chain([section.view.clone().into_any_element()])
                    }),
            )
    }

    fn render_avatar(&self, openness: f32) -> impl IntoElement {
        let is_active = self.is_avatar_active;
        let layer = |image: &Arc<Image>| img(image.clone()).absolute().size(AVATAR_SIZE);
        let lit = layer(&self.avatar_active);
        let lit = if self.has_avatar_changed {
            // The id changes with the state, which restarts the fade.
            lit.with_animation(
                ("avatar-fade", u64::from(is_active)),
                Animation::new(Motion::STANDARD).with_easing(ease_in_out),
                move |lit, progress| {
                    let rise = if is_active { progress } else { 1.0 - progress };
                    lit.opacity(AVATAR_RESTING_GLOW + (1.0 - AVATAR_RESTING_GLOW) * rise)
                },
            )
            .into_any_element()
        } else {
            lit.opacity(if is_active { 1.0 } else { AVATAR_RESTING_GLOW })
                .into_any_element()
        };
        let bot = div()
            .relative()
            .size(AVATAR_SIZE)
            .child(layer(&self.avatar_idle))
            .child(lit);

        div()
            .absolute()
            .top(self.panel_top_at(openness))
            .left(PANEL_MARGIN)
            .size(AVATAR_AREA_SIZE)
            .flex()
            .items_center()
            .justify_center()
            .opacity(openness.clamp(0.0, 1.0))
            .child(bot)
    }
}

impl Render for NotchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.advance_animation(window, cx);
        self.update_avatar(cx);
        let openness = self.reveal.position / REVEAL_OPEN;
        self.place_glass(openness, cx);

        // The whole window listens for the pointer, but only the notch at its
        // top opens the panel; see `pointer_entered`.
        div()
            .id("notch-trigger")
            .size_full()
            .relative()
            .on_hover(cx.listener(|this, is_hovered: &bool, window, cx| {
                if *is_hovered {
                    this.pointer_entered(window, cx);
                }
            }))
            .when(openness > 0.0, |root| {
                root.child(self.render_avatar(openness))
                    .child(self.render_panel(openness, cx))
            })
    }
}
