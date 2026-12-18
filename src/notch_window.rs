//! Places a GPUI window on the display notch.
//!
//! GPUI does not expose the notch's geometry or let a window overlap the menu bar,
//! so this module talks to AppKit directly.

use anyhow::{Context as _, Result, bail};
use gpui::{App, Pixels, Point, Size, Window, point, px, size};
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization as _, NSAppearanceNameDarkAqua,
    NSAutoresizingMaskOptions, NSEvent, NSScreen, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindow,
    NSWindowOrderingMode, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::kCACornerCurveContinuous;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

const FALLBACK_PILL_WIDTH: f64 = 200.0;
const FALLBACK_MENU_BAR_HEIGHT: f64 = 24.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NotchGeometry {
    /// Size of the collapsed panel: the notch itself, or a pill the height of
    /// the menu bar on displays without one.
    pub collapsed_size: Size<Pixels>,
}

impl NotchGeometry {
    pub fn detect() -> Result<Self> {
        let screen = notch_screen()?;
        Ok(Self::for_screen(&screen))
    }

    fn for_screen(screen: &NSScreen) -> Self {
        let frame = screen.frame();
        let notch_height = screen.safeAreaInsets().top;
        let left_of_notch = screen.auxiliaryTopLeftArea().size.width;
        let right_of_notch = screen.auxiliaryTopRightArea().size.width;
        let notch_width = frame.size.width - left_of_notch - right_of_notch;

        if notch_height > 0.0 && left_of_notch > 0.0 && notch_width > 0.0 {
            return Self {
                collapsed_size: size(px(notch_width as f32), px(notch_height as f32)),
            };
        }

        let visible_frame = screen.visibleFrame();
        let menu_bar_height = (frame.origin.y + frame.size.height)
            - (visible_frame.origin.y + visible_frame.size.height);
        let pill_height = if menu_bar_height > 0.0 {
            menu_bar_height
        } else {
            FALLBACK_MENU_BAR_HEIGHT
        };
        Self {
            collapsed_size: size(px(FALLBACK_PILL_WIDTH as f32), px(pill_height as f32)),
        }
    }
}

/// Turns the window into a chromeless panel and pins it to the notch.
pub fn attach_to_notch(window: &Window, panel_size: Size<Pixels>, cx: &mut App) -> Result<()> {
    let ns_window = ns_window(window)?;
    run_outside_app_update(cx, move || {
        // A titled window is kept below the menu bar by AppKit; a borderless one is not.
        ns_window.setStyleMask(NSWindowStyleMask::NonactivatingPanel);
        ns_window.setHasShadow(false);
        ns_window.setMovable(false);
        set_frame_at_top_center(&ns_window, panel_size)
    });
    Ok(())
}

/// Resizes the panel, keeping its top edge centered on the top of the notch screen.
pub fn resize_at_notch(window: &Window, panel_size: Size<Pixels>, cx: &mut App) -> Result<()> {
    let ns_window = ns_window(window)?;
    run_outside_app_update(cx, move || set_frame_at_top_center(&ns_window, panel_size));
    Ok(())
}

/// Where the pointer is relative to the top center of the panel's window:
/// `x` grows to the right of center and `y` grows downward from the top edge.
///
/// This asks the system where the pointer is. GPUI only learns of pointer
/// movement inside the window, so once the pointer leaves, its hover state
/// keeps describing the last place it saw and cannot be used to close the panel.
pub fn pointer_offset_from_top_center(window: &Window) -> Result<Point<Pixels>> {
    let frame = ns_window(window)?.frame();
    let pointer = NSEvent::mouseLocation();
    let center_x = frame.origin.x + frame.size.width / 2.0;
    let top = frame.origin.y + frame.size.height;
    Ok(point(
        px((pointer.x - center_x) as f32),
        px((top - pointer.y) as f32),
    ))
}

/// A pane of frosted glass placed behind part of the window: it blurs
/// whatever is on screen behind it, and is otherwise flat, with no shadow,
/// highlight or depth.
///
/// GPUI draws into a transparent layer, so wherever the UI leaves pixels
/// clear, this pane shows through. Dropping it removes the pane.
pub struct GlassBackdrop {
    view: Retained<NSVisualEffectView>,
}

impl GlassBackdrop {
    pub fn attach(window: &Window) -> Result<Self> {
        let main_thread =
            MainThreadMarker::new().context("AppKit must be used on the main thread")?;
        let ns_window = ns_window(window)?;
        let content_view = ns_window
            .contentView()
            .context("window has no content view")?;

        // The panel's text is light, so the glass must stay dark whatever
        // the system appearance is.
        // SAFETY: the appearance name is a constant provided by AppKit.
        let dark_appearance = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua });
        ns_window.setAppearance(dark_appearance.as_deref());

        let view = NSVisualEffectView::new(main_thread);
        view.setMaterial(NSVisualEffectMaterial::HUDWindow);
        view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        // The window never becomes active, and an inactive pane would turn opaque.
        view.setState(NSVisualEffectState::Active);
        view.setWantsLayer(true);
        view.setHidden(true);
        // Keeps the pane centered and at the same distance from the top
        // while the window is resized around it.
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMinYMargin,
        );
        content_view.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Below, None);
        Ok(Self { view })
    }

    /// Shows the pane horizontally centered, `top` below the window's top edge.
    pub fn show(&self, top: Pixels, pane_size: Size<Pixels>, corner_radius: Pixels, opacity: f32) {
        // SAFETY: the pane is only ever added to a window's content view,
        // which the window keeps alive for as long as the pane is in it.
        let Some(container) = (unsafe { self.view.superview() }) else {
            return;
        };
        let container_size = container.bounds().size;
        let width = f64::from(f32::from(pane_size.width));
        let height = f64::from(f32::from(pane_size.height));
        let top = f64::from(f32::from(top));
        // AppKit measures upward from the bottom edge.
        self.view.setFrame(NSRect::new(
            NSPoint::new(
                (container_size.width - width) / 2.0,
                container_size.height - top - height,
            ),
            NSSize::new(width, height),
        ));
        if let Some(layer) = self.view.layer() {
            layer.setCornerRadius(f64::from(f32::from(corner_radius)));
            // The smooth corner shape the system uses for its own panels.
            // SAFETY: the curve name is a constant provided by Core Animation.
            layer.setCornerCurve(unsafe { kCACornerCurveContinuous });
            layer.setMasksToBounds(true);
        }
        self.view.setAlphaValue(f64::from(opacity.clamp(0.0, 1.0)));
        self.view.setHidden(false);
    }

    pub fn hide(&self) {
        self.view.setHidden(true);
    }
}

impl Drop for GlassBackdrop {
    fn drop(&mut self) {
        self.view.removeFromSuperview();
    }
}

/// AppKit reports frame and style changes to GPUI synchronously, and GPUI handles
/// them by borrowing the `App`. Making those changes while the `App` is already
/// borrowed fails, so they run from a task instead.
fn run_outside_app_update(cx: &mut App, change_window: impl FnOnce() -> Result<()> + 'static) {
    cx.spawn(async move |_| {
        if let Err(error) = change_window() {
            log::error!("failed to update notch panel: {error:#}");
        }
    })
    .detach();
}

fn set_frame_at_top_center(ns_window: &NSWindow, panel_size: Size<Pixels>) -> Result<()> {
    let screen_frame = notch_screen()?.frame();
    let width = f64::from(f32::from(panel_size.width));
    let height = f64::from(f32::from(panel_size.height));
    let screen_top = screen_frame.origin.y + screen_frame.size.height;
    let requested_frame = NSRect::new(
        NSPoint::new(
            screen_frame.origin.x + (screen_frame.size.width - width) / 2.0,
            screen_top - height,
        ),
        NSSize::new(width, height),
    );
    ns_window.setFrame_display(requested_frame, true);

    let actual_frame = ns_window.frame();
    let actual_top = actual_frame.origin.y + actual_frame.size.height;
    if (actual_top - screen_top).abs() > 0.5 {
        bail!(
            "AppKit moved the panel off the top of the screen: top is {actual_top}, expected {screen_top}"
        );
    }
    log::debug!("notch panel frame: {actual_frame:?}");
    Ok(())
}

/// The screen with a notch if any is attached, otherwise the primary screen.
fn notch_screen() -> Result<Retained<NSScreen>> {
    let main_thread = MainThreadMarker::new().context("AppKit must be used on the main thread")?;
    let screens = NSScreen::screens(main_thread);
    screens
        .iter()
        .find(|screen| screen.safeAreaInsets().top > 0.0)
        .or_else(|| screens.firstObject())
        .context("no screens attached")
}

fn ns_window(window: &Window) -> Result<Retained<NSWindow>> {
    let handle = HasWindowHandle::window_handle(window)
        .map_err(|error| anyhow::anyhow!("window has no native handle: {error}"))?;
    let RawWindowHandle::AppKit(app_kit_handle) = handle.as_raw() else {
        bail!("window is not backed by AppKit");
    };
    // SAFETY: GPUI hands out the NSView backing this live window, and `Window`
    // is only reachable on the main thread.
    let ns_view: &NSView = unsafe { app_kit_handle.ns_view.cast::<NSView>().as_ref() };
    ns_view.window().context("view is not attached to a window")
}
