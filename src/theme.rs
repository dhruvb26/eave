//! Design tokens.
//!
//! The palette follows one rule: a single base color at a few opacity tiers,
//! with color reserved for interactive elements.

use std::time::Duration;

use gpui::{Pixels, Rgba, SpringConfig, px, rgb, rgba};

pub struct Theme;

impl Theme {
    pub fn surface() -> Rgba {
        rgb(0x191918)
    }

    pub fn surface_raised() -> Rgba {
        rgb(0x31302e)
    }

    pub fn border() -> Rgba {
        rgba(0xffffff14)
    }

    pub fn text() -> Rgba {
        rgba(0xfffffff2)
    }

    pub fn text_muted() -> Rgba {
        rgba(0xffffff8a)
    }

    pub fn accent() -> Rgba {
        rgb(0x0075de)
    }

    /// Darkens glass just enough for light text to stay readable over a
    /// bright window behind it.
    pub fn glass_tint() -> Rgba {
        rgba(0x00000038)
    }

    /// Fill for a row under the pointer.
    pub fn hover() -> Rgba {
        rgba(0xffffff0f)
    }

    pub fn slider_track() -> Rgba {
        rgba(0xffffff24)
    }

    pub fn slider_thumb() -> Rgba {
        rgb(0xffffff)
    }

    pub fn slider_thumb_pressed() -> Rgba {
        rgb(0xdcdcdc)
    }

    /// Separates the knob from the filled track it sits on.
    pub fn slider_thumb_border() -> Rgba {
        rgba(0x00000040)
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
