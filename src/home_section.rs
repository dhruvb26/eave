//! The top of the panel: a greeting and today's date. Always shown, so the
//! panel is never empty.

use chrono::Local;
use gpui::{App, Context, IntoElement, Pixels, Render, Window, div, prelude::*, px};

use crate::{
    panel::PanelSection,
    theme::{TextSize, Theme},
};

const HEIGHT: Pixels = px(36.0);
/// Lines the text up with the content of the rows in other sections.
const INSET: Pixels = px(8.0);

pub struct HomeSection;

impl PanelSection for HomeSection {
    fn height(&self, _cx: &App) -> Pixels {
        HEIGHT
    }
}

impl Render for HomeSection {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(window);
        let now = Local::now();
        div()
            .h(HEIGHT)
            .px(INSET)
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(TextSize::LABEL)
                    .text_color(theme.text)
                    .child("Hey there!"),
            )
            .child(
                div()
                    .text_size(TextSize::MICRO)
                    .text_color(theme.text_muted)
                    .child(now.format("%A, %-d %B").to_string()),
            )
    }
}
