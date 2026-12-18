//! The app's icon in the menu bar.
//!
//! The app has no Dock icon and no windows to close, so this is the one
//! visible sign that it is running, and the way to quit it.

use anyhow::{Context as _, Result, anyhow};
use objc2::{
    AnyThread as _, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained,
    runtime::NSObject, sel,
};
use objc2_app_kit::{
    NSControlStateValueOff, NSControlStateValueOn, NSImage, NSMenu, NSMenuItem, NSStatusBar,
    NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSData, NSObjectProtocol, ns_string};
use objc2_service_management::{SMAppService, SMAppServiceStatus};

const ICON_SVG: &[u8] = include_bytes!("../assets/menu_bar_icon.svg");

/// Dropping this removes the icon from the menu bar.
pub struct MenuBarItem {
    status_item: Retained<NSStatusItem>,
    // Menu items hold their target weakly.
    _actions: Retained<MenuActions>,
}

impl MenuBarItem {
    pub fn install() -> Result<Self> {
        let main_thread =
            MainThreadMarker::new().context("AppKit must be used on the main thread")?;
        let status_item =
            NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);

        let icon = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(ICON_SVG))
            .context("menu bar icon could not be read")?;
        // A template image is recolored by the system to suit a light or dark
        // menu bar and to show the pressed state.
        icon.setTemplate(true);
        status_item
            .button(main_thread)
            .context("menu bar item has no button")?
            .setImage(Some(&icon));

        let actions = MenuActions::new(main_thread);
        let menu = NSMenu::new(main_thread);

        // SAFETY: `actions` implements this selector and outlives the item.
        let launch_at_login_item = unsafe {
            let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(main_thread),
                ns_string!("Launch at Login"),
                Some(sel!(toggleLaunchAtLogin:)),
                ns_string!(""),
            );
            item.setTarget(Some(&actions));
            item
        };
        show_launch_at_login_state(&launch_at_login_item);
        menu.addItem(&launch_at_login_item);
        menu.addItem(&NSMenuItem::separatorItem(main_thread));

        // SAFETY: `terminate:` is a method of NSApplication, which the menu
        // reaches by sending the action up the responder chain.
        let quit_item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(main_thread),
                ns_string!("Quit Eave"),
                Some(sel!(terminate:)),
                ns_string!("q"),
            )
        };
        menu.addItem(&quit_item);
        status_item.setMenu(Some(&menu));

        Ok(Self {
            status_item,
            _actions: actions,
        })
    }
}

impl Drop for MenuBarItem {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.status_item);
    }
}

/// Shows a checkmark if the system will start the app at login. Read from the
/// system each time, because the person can change it in System Settings.
fn show_launch_at_login_state(item: &NSMenuItem) {
    item.setState(if is_launch_at_login_enabled() {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this type adds
    // no state of its own and does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EaveMenuActions"]
    struct MenuActions;

    impl MenuActions {
        #[unsafe(method(toggleLaunchAtLogin:))]
        fn toggle_launch_at_login(&self, item: &NSMenuItem) {
            let should_enable = !is_launch_at_login_enabled();
            if let Err(error) = set_launch_at_login_enabled(should_enable) {
                log::error!("{error:#}");
            }
            show_launch_at_login_state(item);
        }
    }

    unsafe impl NSObjectProtocol for MenuActions {}
);

impl MenuActions {
    fn new(main_thread: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main_thread).set_ivars(());
        // SAFETY: `init` is NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

fn is_launch_at_login_enabled() -> bool {
    // SAFETY: plain calls on the service object that stands for this app.
    let status = unsafe { SMAppService::mainAppService().status() };
    status == SMAppServiceStatus::Enabled
}

/// The registration follows the app bundle, so it only lasts if the app is
/// run from where it will stay, such as the Applications folder.
fn set_launch_at_login_enabled(is_enabled: bool) -> Result<()> {
    // SAFETY: plain calls on the service object that stands for this app.
    let result = unsafe {
        let service = SMAppService::mainAppService();
        if is_enabled {
            service.registerAndReturnError()
        } else {
            service.unregisterAndReturnError()
        }
    };
    result.map_err(|error| {
        let action = if is_enabled { "adding" } else { "removing" };
        anyhow!(
            "{action} the login item failed: {}",
            error.localizedDescription()
        )
    })
}
