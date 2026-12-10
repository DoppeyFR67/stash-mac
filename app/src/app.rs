//! The app's state on the main thread and the actions the hotkeys and the menu trigger.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2_app_kit::NSWorkspace;

use crate::clip::{Clip, Target};
use crate::settings::{Hotkey, Settings};
use crate::{hotkeys, paths, perms};

pub struct App {
    settings: RefCell<Settings>,
    history_key: Cell<Hotkey>,
    capture_key: Cell<Hotkey>,
    /// The registered hotkeys' ids (`None`: registering failed).
    history_id: Cell<Option<u32>>,
    capture_id: Cell<Option<u32>>,
    clip: Rc<Clip>,
}

/// The two global shortcuts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    History,
    Capture,
}

impl Shortcut {
    pub fn name(self) -> &'static str {
        match self {
            Shortcut::History => "Clipboard History",
            Shortcut::Capture => "Capture Region",
        }
    }

    fn other(self) -> Shortcut {
        match self {
            Shortcut::History => Shortcut::Capture,
            Shortcut::Capture => Shortcut::History,
        }
    }

    fn action(self) -> impl Fn() + 'static {
        move || match self {
            Shortcut::History => with(|a| a.toggle_history(true)),
            Shortcut::Capture => with(|a| a.toggle_capture()),
        }
    }
}

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

/// Run `f` with the app (main thread). Panics if called before [`init`].
pub fn with<R>(f: impl FnOnce(&App) -> R) -> R {
    let app = APP.with_borrow(|a| a.clone()).expect("app not initialised");
    f(&app)
}

pub fn init(settings: Settings) -> anyhow::Result<()> {
    create(settings)?;
    for which in [Shortcut::History, Shortcut::Capture] {
        let key = with(|a| a.hotkey(which));
        match hotkeys::register(key, which.action()) {
            Ok(id) => {
                with(|a| a.slot(which).1.set(Some(id)));
                tracing::info!("hotkey {}: {}", key.label(), which.name());
            }
            Err(e) => tracing::warn!("hotkey {}: {e}", which.name()),
        }
    }
    let p = perms::status();
    tracing::info!("permissions: screen_recording={} accessibility={}", p.screen_recording, p.post_events);
    // Ask once per launch for what is missing, so all prompts come together at setup.
    if !p.screen_recording {
        perms::request_screen_recording();
    }
    if !p.post_events {
        perms::request_post_events();
    }
    Ok(())
}

/// The app's state alone: no hotkeys and no permission prompts (also the snapshot tool).
pub fn create(settings: Settings) -> anyhow::Result<()> {
    // Settings::load already replaced invalid hotkeys with the defaults.
    let history_key = Hotkey::parse(&settings.history_hotkey).map_err(anyhow::Error::msg)?;
    let capture_key = Hotkey::parse(&settings.capture_hotkey).map_err(anyhow::Error::msg)?;
    let clip = Clip::new();
    let app = Rc::new(App {
        settings: RefCell::new(settings),
        history_key: Cell::new(history_key),
        capture_key: Cell::new(capture_key),
        history_id: Cell::new(None),
        capture_id: Cell::new(None),
        clip,
    });
    APP.set(Some(app));
    Ok(())
}

impl App {
    pub fn clip(&self) -> Rc<Clip> {
        self.clip.clone()
    }

    pub fn history_hotkey(&self) -> String {
        self.history_key.get().label()
    }

    pub fn capture_hotkey(&self) -> String {
        self.capture_key.get().label()
    }

    pub fn hotkey(&self, which: Shortcut) -> Hotkey {
        self.slot(which).0.get()
    }

    fn slot(&self, which: Shortcut) -> (&Cell<Hotkey>, &Cell<Option<u32>>) {
        match which {
            Shortcut::History => (&self.history_key, &self.history_id),
            Shortcut::Capture => (&self.capture_key, &self.capture_id),
        }
    }

    /// Change a shortcut now and remember it. On failure (taken by the other shortcut or by
    /// another app) nothing changes; the message says why.
    pub fn set_hotkey(&self, which: Shortcut, key: Hotkey) -> Result<(), String> {
        if key == self.hotkey(which.other()) {
            return Err(format!("{} is already the {} shortcut.", key.label(), which.other().name()));
        }
        let (cell, id) = self.slot(which);
        match id.get() {
            Some(i) => hotkeys::rebind(i, key)?,
            None => id.set(Some(hotkeys::register(key, which.action())?)),
        }
        cell.set(key);
        {
            let mut s = self.settings.borrow_mut();
            match which {
                Shortcut::History => s.history_hotkey = key.to_setting(),
                Shortcut::Capture => s.capture_hotkey = key.to_setting(),
            }
        }
        self.save_settings();
        crate::menubar::set_tooltip(&self.tooltip());
        tracing::info!("hotkey {}: {}", key.label(), which.name());
        Ok(())
    }

    fn save_settings(&self) {
        if let Err(e) = self.settings.borrow().save(&paths::settings()) {
            tracing::warn!("cannot save settings: {e}");
        }
    }

    pub fn tooltip(&self) -> String {
        format!("Stash · {} clipboard · {} capture", self.history_hotkey(), self.capture_hotkey())
    }

    pub fn item_count(&self) -> usize {
        self.clip.len()
    }

    /// `from_hotkey`: paste into the app that was in front; from the menu nothing is pasted.
    pub fn toggle_history(&self, from_hotkey: bool) {
        let target = from_hotkey
            .then(|| NSWorkspace::sharedWorkspace().frontmostApplication())
            .flatten()
            .map(|a| a.processIdentifier())
            .filter(|&pid| pid != std::process::id() as i32)
            .map(|pid| Target { pid });
        self.clip.toggle_panel(target);
    }

    pub fn toggle_capture(&self) {
        if !perms::status().screen_recording {
            perms::request_screen_recording();
        }
        crate::capture::toggle();
    }

    /// The remembered state of the recording pill's microphone toggle.
    pub fn record_microphone(&self) -> bool {
        self.settings.borrow().record_microphone
    }

    pub fn set_record_microphone(&self, on: bool) {
        self.settings.borrow_mut().record_microphone = on;
        self.save_settings();
    }

    pub fn clear_history(&self) {
        self.clip.clear_unpinned();
    }

    /// Persist what needs persisting before the process exits.
    pub fn shutdown(&self) {
        hotkeys::unregister_all();
        crate::record::shutdown();
        crate::capture::shutdown();
        self.clip.hide_panel();
        self.clip.save_now();
        if let Err(e) = self.settings.borrow().save(&paths::settings()) {
            tracing::warn!("cannot save settings: {e}");
        }
        tracing::info!("Stash exiting");
    }
}
