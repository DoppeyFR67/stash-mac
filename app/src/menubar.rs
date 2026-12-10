//! Menu bar item (SPEC §6): left click toggles the history, right click (or ⌃/⌥ click) opens
//! the menu. The controller is also the application delegate and receives "show the history"
//! requests from a second launch.

use anyhow::{Context, Result};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication, NSApplicationDelegate, NSControlStateValueOff,
    NSControlStateValueOn, NSEventMask, NSEventModifierFlags, NSEventType, NSMenu, NSMenuDelegate, NSMenuItem,
    NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSDistributedNotificationCenter, NSNotification, NSObject, NSObjectProtocol};

use crate::util::{ns, symbol};
use crate::{app, paths, startup};

/// Posted by a second launch so the running copy shows its history.
pub const SHOW_NOTIFICATION: &str = "local.stash.mac.show";

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "StashController"]
    pub struct Controller;

    impl Controller {
        #[unsafe(method(statusClicked:))]
        fn status_clicked(&self, _sender: &AnyObject) {
            let mtm = self.mtm();
            let menu = NSApplication::sharedApplication(mtm).currentEvent().is_some_and(|e| {
                e.r#type() == NSEventType::RightMouseUp
                    || e.modifierFlags().intersects(NSEventModifierFlags::Control | NSEventModifierFlags::Option)
            });
            if menu {
                UI.with_borrow(|ui| {
                    if let Some(ui) = ui {
                        ui.item.setMenu(Some(&ui.menu));
                        if let Some(button) = ui.item.button(mtm) {
                            // SAFETY: clicking our own status button; with the menu attached
                            // this tracks the menu and returns when it closes.
                            unsafe { button.performClick(None) };
                        }
                        ui.item.setMenu(None);
                    }
                });
            } else {
                app::with(|a| a.toggle_history(false));
            }
        }

        #[unsafe(method(showHistory:))]
        fn show_history(&self, _sender: &AnyObject) {
            app::with(|a| a.toggle_history(false));
        }

        #[unsafe(method(capture:))]
        fn capture(&self, _sender: &AnyObject) {
            app::with(|a| a.toggle_capture());
        }

        #[unsafe(method(openFolder:))]
        fn open_folder(&self, _sender: &AnyObject) {
            let dir = paths::captures();
            let _ = std::fs::create_dir_all(&dir);
            crate::util::open(&dir.display().to_string());
        }

        #[unsafe(method(clearHistory:))]
        fn clear_history(&self, _sender: &AnyObject) {
            let mtm = self.mtm();
            let alert = NSAlert::new(mtm);
            alert.setMessageText(&ns("Clear clipboard history?"));
            alert.setInformativeText(&ns("Everything except pinned items is removed."));
            alert.addButtonWithTitle(&ns("Clear"));
            alert.addButtonWithTitle(&ns("Cancel"));
            #[allow(deprecated)]
            NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
            if alert.runModal() == NSAlertFirstButtonReturn {
                app::with(|a| a.clear_history());
            }
        }

        #[unsafe(method(toggleLogin:))]
        fn toggle_login(&self, _sender: &AnyObject) {
            let on = !startup::enabled();
            match startup::set_enabled(on) {
                Ok(()) => tracing::info!("start at login {}", if on { "on" } else { "off" }),
                Err(e) => tracing::warn!("start at login: {e}"),
            }
        }

        #[unsafe(method(showSettings:))]
        fn show_settings(&self, _sender: &AnyObject) {
            crate::prefs::show();
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: &AnyObject) {
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }

        #[unsafe(method(otherLaunch:))]
        fn other_launch(&self, _note: &NSNotification) {
            app::with(|a| a.toggle_history(false));
        }
    }

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSMenuDelegate for Controller {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            self.rebuild(menu);
        }
    }

    unsafe impl NSApplicationDelegate for Controller {
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_handle_reopen(&self, _app: &NSApplication, _visible: bool) -> bool {
            app::with(|a| a.toggle_history(false));
            false
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _note: &NSNotification) {
            app::with(|a| a.shutdown());
        }
    }
);

impl Controller {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }

    fn item(&self, title: &str, action: Option<Sel>, key: &str, mods: NSEventModifierFlags) -> Retained<NSMenuItem> {
        let mtm = self.mtm();
        // SAFETY: designated initializer; the action is one of this class's methods.
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &ns(title), action, &ns(key))
        };
        if !key.is_empty() {
            item.setKeyEquivalentModifierMask(mods);
        }
        if action.is_some() {
            let target: &AnyObject = self;
            // SAFETY: the controller outlives the menu (both live in `UI`).
            unsafe { item.setTarget(Some(target)) };
        }
        item
    }

    fn rebuild(&self, menu: &NSMenu) {
        let mtm = self.mtm();
        menu.removeAllItems();
        let (count, history_key, capture_key) = app::with(|a| (a.item_count(), a.history_hotkey(), a.capture_hotkey()));
        let header = NSMenuItem::sectionHeaderWithTitle(&ns(&match count {
            0 => "Stash".to_string(),
            1 => "Stash · 1 item".to_string(),
            n => format!("Stash · {n} items"),
        }), mtm);
        menu.addItem(&header);
        let none = NSEventModifierFlags::empty();
        let history = self.item("Clipboard History", Some(sel!(showHistory:)), "", none);
        history.setSubtitle(Some(&ns(&history_key)));
        menu.addItem(&history);
        let capture = self.item("Capture Region", Some(sel!(capture:)), "", none);
        capture.setSubtitle(Some(&ns(&capture_key)));
        menu.addItem(&capture);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&self.item("Open Captures Folder", Some(sel!(openFolder:)), "", none));
        menu.addItem(&self.item("Clear Clipboard History…", Some(sel!(clearHistory:)), "", none));
        let login = self.item("Open at Login", Some(sel!(toggleLogin:)), "", none);
        login.setState(if startup::enabled() { NSControlStateValueOn } else { NSControlStateValueOff });
        menu.addItem(&login);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&self.item("Settings…", Some(sel!(showSettings:)), ",", NSEventModifierFlags::Command));
        menu.addItem(&self.item("Quit Stash", Some(sel!(quit:)), "q", NSEventModifierFlags::Command));
    }
}

struct Ui {
    item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
    _controller: Retained<Controller>,
}

thread_local! {
    static UI: std::cell::RefCell<Option<Ui>> = const { std::cell::RefCell::new(None) };
}

/// Create the status item, the menu and the app delegate. Main thread, before `NSApp.run()`.
pub fn install(mtm: MainThreadMarker, tooltip: &str) -> Result<()> {
    let app = NSApplication::sharedApplication(mtm);
    let controller = Controller::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*controller)));

    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    item.setAutosaveName(Some(&ns("local.stash.mac")));
    let button = item.button(mtm).context("the status item has no button")?;
    let image = symbol("list.clipboard").or_else(|| symbol("doc.on.clipboard")).context("no menu bar symbol")?;
    image.setTemplate(true);
    image.setAccessibilityDescription(Some(&ns("Stash")));
    button.setImage(Some(&image));
    button.setToolTip(Some(&ns(tooltip)));
    let target: &AnyObject = &controller;
    // SAFETY: the controller outlives the button (both live in `UI`).
    unsafe {
        button.setTarget(Some(target));
        button.setAction(Some(sel!(statusClicked:)));
    }
    button.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);

    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    menu.setDelegate(Some(ProtocolObject::from_ref(&*controller)));

    // SAFETY: the observer (controller) lives for the rest of the process in `UI`; the selector
    // takes one NSNotification argument.
    unsafe {
        NSDistributedNotificationCenter::defaultCenter().addObserver_selector_name_object(
            &controller,
            sel!(otherLaunch:),
            Some(&ns(SHOW_NOTIFICATION)),
            None,
        );
    }
    UI.set(Some(Ui { item, menu, _controller: controller }));
    Ok(())
}

/// The menu bar icon's tooltip (after a shortcut changed).
pub fn set_tooltip(text: &str) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    UI.with_borrow(|ui| {
        if let Some(b) = ui.as_ref().and_then(|u| u.item.button(mtm)) {
            b.setToolTip(Some(&ns(text)));
        }
    });
}

/// Ask an already running copy to show its history.
pub fn signal_running_copy() {
    // SAFETY: posting a notification without object or user info.
    unsafe {
        NSDistributedNotificationCenter::defaultCenter().postNotificationName_object_userInfo_deliverImmediately(
            &ns(SHOW_NOTIFICATION),
            None,
            None,
            true,
        );
    }
}
