//! Eave's mascot: a big sleepy shape that shelters a small wide-awake dot,
//! the way an eave shelters what is beneath it.
//!
//! `assets/app_icon.svg` and `assets/menu_bar_icon.svg` show the same pair.

use std::{
    f32::consts::TAU,
    time::{Duration, Instant},
};

use gpui::{
    Animation, AnimationExt as _, App, AppContext as _, Bounds, Context, Entity, IntoElement,
    LineCap, PathBuilder, PathStyle, Pixels, Point, Render, Rgba, StrokeOptions, Window, canvas,
    div, fill, point, prelude::*, px, rgb, size,
};

use crate::{
    panel::Activity,
    theme::{Motion, Theme},
};

const GRID: f32 = 40.0;
pub const AVATAR_SIZE: Pixels = px(48.0);

const SWAY_PIVOT: (f32, f32) = (12.0, 37.0);
const SWAY_DEGREES: f32 = -5.0;
const BIG_EYES: [(f32, f32); 2] = [(12.8, 16.2), (23.0, 14.6)];
const DOT_CENTER: (f32, f32) = (30.6, 30.6);
const DOT_RADIUS: f32 = 7.0;
const DOT_EYE_RADIUS: f32 = 1.5;
/// From the middle of the dot's face to either eye.
const DOT_EYE_REACH: f32 = 2.4;
/// Where the dot's face sits when it looks at the panel, from its center.
const DOT_GAZE: (f32, f32) = (0.6, -1.6);
const DOT_GLANCE: (f32, f32) = (-1.2, -3.0);
const DOT_HOP: f32 = 2.4;

const BEAT: Duration = Duration::from_millis(640);
const BLINK_EVERY: Duration = Duration::from_millis(4200);
const BLINK_LENGTH: Duration = Duration::from_millis(180);
const GLANCE_EVERY: Duration = Duration::from_millis(9500);
const GLANCE_LENGTH: Duration = Duration::from_millis(1500);
const STIR_EVERY: Duration = Duration::from_millis(23000);
const STIR_LENGTH: Duration = Duration::from_millis(1800);
const TURN_LENGTH: Duration = Duration::from_millis(160);
const PLAYING_FPS: f32 = 60.0;
const RESTING_FPS: f32 = 30.0;

pub struct Avatar {
    born_at: Instant,
    activity: Activity,
    previous_activity: Activity,
    activity_changed_at: Instant,
    is_dot_blue: bool,
}

impl Avatar {
    pub fn new(cx: &mut App) -> Entity<Self> {
        cx.new(|_| {
            let now = Instant::now();
            Self {
                born_at: now,
                activity: Activity::Quiet,
                previous_activity: Activity::Quiet,
                activity_changed_at: now,
                is_dot_blue: true,
            }
        })
    }

    pub fn set_activity(&mut self, activity: Activity, cx: &mut Context<Self>) {
        if self.activity != activity {
            self.previous_activity = self.activity;
            self.activity = activity;
            self.activity_changed_at = Instant::now();
            cx.notify();
        }
    }

    pub fn pick_dot_color(&mut self, cx: &mut Context<Self>) {
        self.is_dot_blue = fastrand::bool();
        cx.notify();
    }

    fn pose(&self, now: Instant) -> Pose {
        let since_change = now - self.activity_changed_at;
        let change = fraction(since_change, Motion::STANDARD);
        // Dancing swells and dies down rather than starting mid-hop.
        let energy = if self.activity == Activity::Playing {
            change
        } else if self.previous_activity == Activity::Playing {
            1.0 - change
        } else {
            0.0
        };
        Pose::at(now - self.born_at, self.activity, energy)
    }
}

fn fraction(elapsed: Duration, length: Duration) -> f32 {
    (elapsed.as_secs_f32() / length.as_secs_f32()).min(1.0)
}

/// The time left in something that happens for `length` at the end of every
/// `interval`, or `None` between two of them.
fn time_left(time: Duration, interval: Duration, length: Duration) -> Option<Duration> {
    let left = interval.as_secs_f32() - time.as_secs_f32() % interval.as_secs_f32();
    (left <= length.as_secs_f32()).then(|| Duration::from_secs_f32(left))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum BigEyes {
    Asleep,
    Open,
    Happy,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    big_eyes: BigEyes,
    /// From 0, standing, to 1, leaning back with the dot in the air.
    hop: f32,
    /// How far the dot has turned to look up at the big one, from 0 to 1.
    glance: f32,
    dot_eye_openness: f32,
    is_dot_asleep: bool,
}

impl Pose {
    const RESTING: Self = Self {
        big_eyes: BigEyes::Asleep,
        hop: 0.0,
        glance: 0.0,
        dot_eye_openness: 1.0,
        is_dot_asleep: false,
    };

    fn at(time: Duration, activity: Activity, energy: f32) -> Self {
        let beat = time.as_secs_f32() / BEAT.as_secs_f32();
        let hop = energy * (1.0 - (beat * TAU).cos()) / 2.0;
        let dot_eye_openness = time_left(time, BLINK_EVERY, BLINK_LENGTH)
            .map_or(1.0, |left| (fraction(left, BLINK_LENGTH) * 2.0 - 1.0).abs());
        match activity {
            Activity::Playing => Self {
                big_eyes: BigEyes::Happy,
                hop,
                dot_eye_openness,
                ..Self::RESTING
            },
            Activity::Muted => Self {
                hop,
                is_dot_asleep: true,
                ..Self::RESTING
            },
            Activity::Quiet => Self {
                big_eyes: if time_left(time, STIR_EVERY, STIR_LENGTH).is_some() {
                    BigEyes::Open
                } else {
                    BigEyes::Asleep
                },
                hop,
                glance: time_left(time, GLANCE_EVERY, GLANCE_LENGTH).map_or(0.0, |left| {
                    fraction(left, TURN_LENGTH).min(fraction(GLANCE_LENGTH - left, TURN_LENGTH))
                }),
                dot_eye_openness,
                is_dot_asleep: false,
            },
        }
    }
}

struct Pen<'a> {
    window: &'a mut Window,
    origin: Point<Pixels>,
    unit: f32,
}

impl Pen<'_> {
    fn position(&self, (x, y): (f32, f32)) -> Point<Pixels> {
        self.origin + point(px(x * self.unit), px(y * self.unit))
    }

    fn ellipse(&mut self, center: (f32, f32), radii: (f32, f32), color: Rgba) {
        let extent = size(px(radii.0 * 2.0 * self.unit), px(radii.1 * 2.0 * self.unit));
        let bounds = Bounds::centered_at(self.position(center), extent);
        let corner = extent.width.min(extent.height) / 2.0;
        self.window
            .paint_quad(fill(bounds, color).corner_radii(corner));
    }

    fn path(&mut self, path: PathBuilder, color: Rgba) {
        match path.build() {
            Ok(path) => self.window.paint_path(path, color),
            Err(error) => log::error!("failed to draw mascot: {error:#}"),
        }
    }

    fn round_stroke(&self, width: f32) -> PathBuilder {
        PathBuilder::default().with_style(PathStyle::Stroke(StrokeOptions {
            line_width: width * self.unit,
            line_cap: LineCap::Round,
            ..Default::default()
        }))
    }

    /// A closed eye: a short curve that sags by `sag`, or arches if negative.
    fn closed_eye(&mut self, center: (f32, f32), width: f32, sag: f32, weight: f32, color: Rgba) {
        let (x, y) = center;
        let mut path = self.round_stroke(weight);
        path.move_to(self.position((x - width / 2.0, y)));
        path.curve_to(
            self.position((x + width / 2.0, y)),
            self.position((x, y + sag)),
        );
        self.path(path, color);
    }

    fn big_outline(&self, mut path: PathBuilder, degrees: f32) -> PathBuilder {
        let at = |x, y| self.position(sway((x, y), degrees));
        path.move_to(at(16.5, 2.5));
        for [a, b, to] in [
            [(28.0, 1.5), (38.5, 8.5), (38.3, 17.0)],
            [(38.1, 21.2), (34.0, 21.4), (30.6, 20.9)],
            [(24.4, 20.0), (20.2, 24.4), (20.4, 30.0)],
            [(20.6, 35.0), (17.5, 37.8), (12.0, 37.5)],
            [(4.2, 37.0), (1.8, 29.0), (2.0, 20.5)],
            [(2.2, 10.5), (6.5, 3.4), (16.5, 2.5)],
        ] {
            path.cubic_bezier_to(at(to.0, to.1), at(a.0, a.1), at(b.0, b.1));
        }
        path.close();
        path
    }

    fn pair(&mut self, pose: Pose, theme: Theme, is_dot_blue: bool) {
        let degrees = SWAY_DEGREES * pose.hop;
        let dot = (DOT_CENTER.0, DOT_CENTER.1 - DOT_HOP * pose.hop);

        let big = self.big_outline(PathBuilder::fill(), degrees);
        self.path(big, theme.ink);
        for eye in BIG_EYES {
            let eye = sway(eye, degrees);
            match pose.big_eyes {
                BigEyes::Asleep => self.closed_eye(eye, 5.4, 2.7, 2.1, theme.surface),
                BigEyes::Happy => self.closed_eye(eye, 5.4, -2.7, 2.1, theme.surface),
                BigEyes::Open => self.ellipse(eye, (1.9, 2.5), theme.surface),
            }
        }

        let (dot_color, face_color) = if is_dot_blue {
            (theme.accent, rgb(0xffffff))
        } else {
            (theme.ink, theme.surface)
        };
        self.ellipse(dot, (DOT_RADIUS, DOT_RADIUS), dot_color);
        for side in [-1.0, 1.0] {
            if pose.is_dot_asleep {
                self.closed_eye((dot.0 + side * 2.6, dot.1), 3.2, 1.6, 1.5, face_color);
                continue;
            }
            let turned = |from: f32, to: f32| from + (to - from) * pose.glance;
            let eye = (
                dot.0 + turned(DOT_GAZE.0, DOT_GLANCE.0) + side * DOT_EYE_REACH,
                dot.1 + turned(DOT_GAZE.1, DOT_GLANCE.1),
            );
            let height = DOT_EYE_RADIUS * pose.dot_eye_openness.max(0.25);
            self.ellipse(eye, (DOT_EYE_RADIUS, height), face_color);
        }
    }
}

fn sway((x, y): (f32, f32), degrees: f32) -> (f32, f32) {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (dx, dy) = (x - SWAY_PIVOT.0, y - SWAY_PIVOT.1);
    (
        SWAY_PIVOT.0 + dx * cos - dy * sin,
        SWAY_PIVOT.1 + dx * sin + dy * cos,
    )
}

impl Render for Avatar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(window);
        let pose = if cx.reduce_motion() {
            Pose::at(Duration::ZERO, self.activity, 0.0)
        } else {
            self.pose(Instant::now())
        };
        let is_dot_blue = self.is_dot_blue;
        let (id, fps) = if self.activity == Activity::Playing {
            ("avatar-playing", PLAYING_FPS)
        } else {
            ("avatar-resting", RESTING_FPS)
        };
        div()
            .size(AVATAR_SIZE)
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        Pen {
                            window,
                            origin: bounds.origin,
                            unit: f32::from(bounds.size.width) / GRID,
                        }
                        .pair(pose, theme, is_dot_blue);
                    },
                )
                .size_full(),
            )
            // Changes nothing itself: it only keeps the pair being redrawn.
            .with_animation(
                id,
                Animation::new(Duration::from_secs(1))
                    .repeat()
                    .with_max_fps(fps),
                |pair, _| pair,
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_music_makes_the_pair_hop() {
        let mid_beat = BEAT / 2;
        assert!(Pose::at(mid_beat, Activity::Playing, 1.0).hop > 0.99);
        assert_eq!(Pose::at(mid_beat, Activity::Quiet, 0.0).hop, 0.0);
        assert_eq!(Pose::at(mid_beat, Activity::Muted, 0.0).hop, 0.0);
    }

    #[test]
    fn a_glance_turns_up_and_back() {
        let glance = |time| Pose::at(time, Activity::Quiet, 0.0).glance;
        let start = GLANCE_EVERY - GLANCE_LENGTH;
        assert_eq!(glance(start - Duration::from_millis(1)), 0.0);
        assert_eq!(glance(start + GLANCE_LENGTH / 2), 1.0);
        assert!(glance(GLANCE_EVERY - Duration::from_millis(1)) < 0.05);
    }
}
