//! Eave: a personal corner that opens beneath the notch.

// AppKit is reached only from the two modules that wrap it.
#![deny(unsafe_code)]

mod audio_section;
mod avatar;
mod home_section;
#[allow(unsafe_code)]
mod menu_bar;
mod mixer;
#[allow(unsafe_code)]
mod notch_window;
mod panel;
mod settings;
mod slider;
mod theme;

use std::{path::PathBuf, thread};

use anyhow::Result;
use futures::{StreamExt as _, channel::mpsc};
use gpui::{
    ActivationPolicy, App, AppContext as _, Bounds, Entity, TaskExt as _, WindowAppearance,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};

use audio_section::AudioSection;
use home_section::HomeSection;
use menu_bar::MenuBarItem;
use mixer::Mixer;
use notch_window::NotchGeometry;
use panel::NotchView;
use settings::{Appearance, Settings};
use signal_hook::{
    consts::{SIGHUP, SIGINT, SIGTERM},
    iterator::Signals,
};

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .format_timestamp_millis()
        .init();

    let (settings, settings_path) = load_settings();
    let termination_signals = listen_for_termination_signals()?;

    match audio::restore_apps_silenced_by_previous_run() {
        Ok(0) => {}
        Ok(restored_count) => log::warn!("restored {restored_count} apps left silenced"),
        Err(error) => log::error!("failed to check for silenced apps: {error:#}"),
    }

    gpui_platform::application().run(move |cx: &mut App| {
        quit_on_termination_signal(termination_signals, cx);
        apply_appearance(settings.appearance, cx);
        let (appearance_sender, appearance_choices) = mpsc::unbounded();
        if settings.show_in_menu_bar {
            show_menu_bar_item(settings.appearance, appearance_sender, cx);
        }
        if let Err(error) = open_notch_panel(settings, settings_path, appearance_choices, cx) {
            log::error!("failed to open notch panel: {error:#}");
            cx.quit();
        }
    });
    Ok(())
}

/// Catches the signals that would otherwise kill the process outright.
///
/// An app whose audio is tapped stays muted until the tap is torn down, so
/// Ctrl-C must go through a normal quit rather than end the process mid-flight.
fn listen_for_termination_signals() -> Result<mpsc::UnboundedReceiver<i32>> {
    let (sender, receiver) = mpsc::unbounded();
    let mut signals = Signals::new([SIGINT, SIGTERM, SIGHUP])?;
    thread::Builder::new()
        .name("termination-signals".into())
        .spawn(move || {
            for signal in signals.forever() {
                if sender.unbounded_send(signal).is_err() {
                    break;
                }
            }
        })?;
    Ok(receiver)
}

fn quit_on_termination_signal(mut signals: mpsc::UnboundedReceiver<i32>, cx: &mut App) {
    cx.spawn(async move |cx| {
        if let Some(signal) = signals.next().await {
            log::info!("received signal {signal}, quitting");
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

fn apply_appearance(appearance: Appearance, cx: &App) {
    cx.set_window_appearance(match appearance {
        Appearance::System => None,
        Appearance::Light => Some(WindowAppearance::Light),
        Appearance::Dark => Some(WindowAppearance::Dark),
    });
}

fn follow_appearance_choices(
    mut choices: mpsc::UnboundedReceiver<Appearance>,
    mixer: Entity<Mixer>,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        while let Some(appearance) = choices.next().await {
            cx.update(|cx| {
                apply_appearance(appearance, cx);
                mixer.update(cx, |mixer, cx| mixer.remember_appearance(appearance, cx));
            });
        }
    })
    .detach();
}

/// Keeps the menu bar item alive for as long as the app runs.
struct MenuBarItemHandle(
    #[expect(dead_code, reason = "held only to keep the item installed")] MenuBarItem,
);

impl gpui::Global for MenuBarItemHandle {}

fn show_menu_bar_item(
    appearance: Appearance,
    appearance_sender: mpsc::UnboundedSender<Appearance>,
    cx: &mut App,
) {
    match MenuBarItem::install(appearance, appearance_sender) {
        Ok(menu_bar_item) => cx.set_global(MenuBarItemHandle(menu_bar_item)),
        Err(error) => log::error!("failed to show menu bar item: {error:#}"),
    }
}

/// Settings that cannot be read or located fall back to defaults: the app
/// still works without its memory.
fn load_settings() -> (Settings, Option<PathBuf>) {
    let settings_path = match Settings::default_path() {
        Ok(settings_path) => settings_path,
        Err(error) => {
            log::error!("volumes will not be saved: {error:#}");
            return (Settings::default(), None);
        }
    };
    let settings = Settings::load(&settings_path).unwrap_or_else(|error| {
        log::error!("starting with default settings: {error:#}");
        Settings::default()
    });
    (settings, Some(settings_path))
}

fn open_notch_panel(
    settings: Settings,
    settings_path: Option<PathBuf>,
    appearance_choices: mpsc::UnboundedReceiver<Appearance>,
    cx: &mut App,
) -> Result<()> {
    let geometry = NotchGeometry::detect()?;
    log::info!("notch geometry: {geometry:?}");

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            geometry.collapsed_size,
            cx,
        ))),
        titlebar: None,
        kind: WindowKind::PopUp,
        focus: false,
        is_movable: false,
        is_resizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        // The panel never becomes the active window, and its animations must
        // not be held to the reduced frame rate of inactive windows.
        inactive_frame_interval: None,
        ..Default::default()
    };

    cx.open_window(options, move |window, cx| {
        if let Err(error) = notch_window::attach_to_notch(window, geometry.collapsed_size, cx) {
            log::error!("failed to place notch panel: {error:#}");
        }
        // Opening a window makes GPUI turn the app into a regular one with a
        // Dock icon, so the choice to stay out of the Dock is made afterwards.
        cx.set_activation_policy(ActivationPolicy::Accessory);
        let mixer = Mixer::new(settings, settings_path, cx);
        follow_appearance_choices(appearance_choices, mixer.clone(), cx);
        let home_section = cx.new(|_| HomeSection);
        let audio_section = AudioSection::new(mixer, cx);
        cx.new(|cx| {
            let mut view = NotchView::new(geometry, window, cx);
            view.add_section(home_section, cx);
            view.add_section(audio_section, cx);
            view
        })
    })
    .detach_and_log_err(cx);
    Ok(())
}
