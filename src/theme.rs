//! Design tokens.
//!
//! Everything is flat: solid fills and hairline borders, with no shadow, blur
//! or highlight. The palette follows one rule in both its light and its dark
//! form: a single base color at a few opacity tiers, with blue reserved for
//! interactive elements.

use std::time::Duration;

use gpui::{Pixels, Rgba, SpringConfig, Window, WindowAppearance, px, rgb, rgba};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub surface: Rgba,
    pub surface_raised: Rgba,
    pub border: Rgba,
    pub text: Rgba,
    pub text_muted: Rgba,
    pub ink: Rgba,
    pub accent: Rgba,
    pub accent_pressed: Rgba,
    /// Fill for a row under the pointer.
    pub hover: Rgba,
    pub slider_track: Rgba,
}

impl Theme {
    pub fn current(window: &Window) -> Self {
        match window.appearance() {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::light(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
        }
    }

    fn light() -> Self {
        Self {
            surface: rgb(0xffffff),
            surface_raised: rgb(0xf6f5f4),
            border: rgba(0x0000001a),
            text: rgba(0x000000f2),
            text_muted: rgba(0x0000008a),
            ink: rgb(0x000000),
            accent: rgb(0x097fe8),
            accent_pressed: rgb(0x005bab),
            hover: rgba(0x0000000d),
            slider_track: rgba(0x0000001a),
        }
    }

    fn dark() -> Self {
        Self {
            surface: rgb(0x191918),
            surface_raised: rgb(0x31302e),
            border: rgba(0xffffff1a),
            text: rgba(0xfffffff2),
            text_muted: rgba(0xffffff8a),
            ink: rgb(0xffffff),
            accent: rgb(0x097fe8),
            accent_pressed: rgb(0x0075de),
            hover: rgba(0xffffff0f),
            slider_track: rgba(0xffffff24),
        }
    }
}

pub struct Radius;

impl Radius {
    pub const SMALL: Pixels = px(5.0);
}

pub struct Motion;

impl Motion {
    pub const STANDARD: Duration = Duration::from_millis(200);
    /// Grows a shape: settles in under 0.2s, fast enough to read as immediate,
    /// with a trace of overshoot so it still feels physical.
    pub const SPRING_EXPAND: SpringConfig = SpringConfig::new(900.0, 54.0, 1.0);
    /// Shrinks a shape: critically damped, so it never bounces back open.
    pub const SPRING_COLLAPSE: SpringConfig = SpringConfig::new(1100.0, 66.4, 1.0);
}

pub struct TextSize;

impl TextSize {
    pub const LABEL: Pixels = px(13.0);
    pub const MICRO: Pixels = px(12.0);
}
