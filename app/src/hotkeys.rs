//! Global hotkeys through Carbon's `RegisterEventHotKey`: no permission needed, the key press is
//! swallowed (the frontmost app never sees it) and the handler runs on the main thread.

use std::cell::RefCell;
use std::ffi::c_void;

use crate::settings::Hotkey;

type OSStatus = i32;
type EventTargetRef = *mut c_void;
type EventHandlerRef = *mut c_void;
type EventHandlerCallRef = *mut c_void;
type EventRef = *mut c_void;
type EventHotKeyRef = *mut c_void;
type EventHandlerUPP = unsafe extern "C" fn(EventHandlerCallRef, EventRef, *mut c_void) -> OSStatus;

#[repr(C)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> EventTargetRef;
    fn InstallEventHandler(
        target: EventTargetRef,
        handler: EventHandlerUPP,
        num_types: u32,
        list: *const EventTypeSpec,
        user_data: *mut c_void,
        out_ref: *mut EventHandlerRef,
    ) -> OSStatus;
    fn RegisterEventHotKey(
        key_code: u32,
        modifiers: u32,
        id: EventHotKeyID,
        target: EventTargetRef,
        options: u32,
        out_ref: *mut EventHotKeyRef,
    ) -> OSStatus;
    fn UnregisterEventHotKey(r: EventHotKeyRef) -> OSStatus;
    fn GetEventParameter(
        event: EventRef,
        name: u32,
        desired_type: u32,
        actual_type: *mut u32,
        buffer_size: usize,
        actual_size: *mut usize,
        data: *mut c_void,
    ) -> OSStatus;
}

const fn fourcc(s: &[u8; 4]) -> u32 {
    (s[0] as u32) << 24 | (s[1] as u32) << 16 | (s[2] as u32) << 8 | s[3] as u32
}

const SIGNATURE: u32 = fourcc(b"STSH");
const K_EVENT_CLASS_KEYBOARD: u32 = fourcc(b"keyb");
const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
const K_EVENT_PARAM_DIRECT_OBJECT: u32 = fourcc(b"----");
const TYPE_EVENT_HOT_KEY_ID: u32 = fourcc(b"hkid");

struct Entry {
    id: u32,
    hotkey: Hotkey,
    /// Null while suspended.
    hotkey_ref: EventHotKeyRef,
    action: Box<dyn Fn()>,
}

thread_local! {
    static ENTRIES: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
    static INSTALLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

unsafe extern "C" fn on_hotkey(_call: EventHandlerCallRef, event: EventRef, _data: *mut c_void) -> OSStatus {
    let mut hk = EventHotKeyID::default();
    // SAFETY: reading the documented direct-object parameter of a hot-key event into a
    // correctly sized struct.
    let status = unsafe {
        GetEventParameter(
            event,
            K_EVENT_PARAM_DIRECT_OBJECT,
            TYPE_EVENT_HOT_KEY_ID,
            std::ptr::null_mut(),
            std::mem::size_of::<EventHotKeyID>(),
            std::ptr::null_mut(),
            (&mut hk as *mut EventHotKeyID).cast(),
        )
    };
    if status != 0 || hk.signature != SIGNATURE {
        return -9874; // eventNotHandledErr
    }
    // Run the action after the Carbon dispatch returns, so it may open windows or menus freely.
    let id = hk.id;
    crate::util::on_main(move || {
        ENTRIES.with_borrow(|entries| {
            if let Some(e) = entries.iter().find(|e| e.id == id) {
                (e.action)();
            }
        })
    });
    0
}

/// Register `hotkey` to run `action` on the main thread; returns its id for [`rebind`]. Main
/// thread only.
pub fn register(hotkey: Hotkey, action: impl Fn() + 'static) -> Result<u32, String> {
    // SAFETY: Carbon event APIs on the main thread; the handler is a static function and the
    // event type list outlives the call.
    unsafe {
        let target = GetApplicationEventTarget();
        if !INSTALLED.get() {
            let spec = EventTypeSpec { event_class: K_EVENT_CLASS_KEYBOARD, event_kind: K_EVENT_HOT_KEY_PRESSED };
            let mut handler = std::ptr::null_mut();
            let st = InstallEventHandler(target, on_hotkey, 1, &spec, std::ptr::null_mut(), &mut handler);
            if st != 0 {
                return Err(format!("InstallEventHandler failed ({st})"));
            }
            INSTALLED.set(true);
        }
    }
    let id = ENTRIES.with_borrow(|e| e.iter().map(|x| x.id).max().unwrap_or(0) + 1);
    let hotkey_ref = carbon_register(hotkey, id)?;
    ENTRIES.with_borrow_mut(|e| e.push(Entry { id, hotkey, hotkey_ref, action: Box::new(action) }));
    Ok(id)
}

fn carbon_register(hotkey: Hotkey, id: u32) -> Result<EventHotKeyRef, String> {
    let mut hotkey_ref = std::ptr::null_mut();
    // SAFETY: Carbon on the main thread; the out pointer is valid.
    let st = unsafe {
        RegisterEventHotKey(
            hotkey.key_code,
            hotkey.modifiers,
            EventHotKeyID { signature: SIGNATURE, id },
            GetApplicationEventTarget(),
            0,
            &mut hotkey_ref,
        )
    };
    if st != 0 {
        // -9878 eventHotKeyExistsErr: another app owns this combination.
        return Err(format!("{} is used by another app", hotkey.label()));
    }
    Ok(hotkey_ref)
}

/// Move hotkey `id` to a new combination. The new one is registered before the old one goes,
/// so on failure nothing changes.
pub fn rebind(id: u32, hotkey: Hotkey) -> Result<(), String> {
    let (old, old_ref) =
        ENTRIES.with_borrow(|e| e.iter().find(|x| x.id == id).map(|x| (x.hotkey, x.hotkey_ref))).ok_or("unknown hotkey")?;
    if old == hotkey && !old_ref.is_null() {
        return Ok(());
    }
    let new_ref = carbon_register(hotkey, id)?;
    if !old_ref.is_null() {
        // SAFETY: a ref returned by RegisterEventHotKey, released once.
        unsafe { UnregisterEventHotKey(old_ref) };
    }
    ENTRIES.with_borrow_mut(|e| {
        if let Some(x) = e.iter_mut().find(|x| x.id == id) {
            x.hotkey = hotkey;
            x.hotkey_ref = new_ref;
        }
    });
    Ok(())
}

/// Let every hotkey reach the app as a key press (while a shortcut is being recorded).
pub fn suspend() {
    ENTRIES.with_borrow_mut(|entries| {
        for e in entries.iter_mut().filter(|e| !e.hotkey_ref.is_null()) {
            // SAFETY: a ref returned by RegisterEventHotKey, released once.
            unsafe { UnregisterEventHotKey(e.hotkey_ref) };
            e.hotkey_ref = std::ptr::null_mut();
        }
    });
}

/// Undo [`suspend`].
pub fn resume() {
    ENTRIES.with_borrow_mut(|entries| {
        for e in entries.iter_mut().filter(|e| e.hotkey_ref.is_null()) {
            match carbon_register(e.hotkey, e.id) {
                Ok(r) => e.hotkey_ref = r,
                Err(err) => tracing::warn!("hotkey {}: {err}", e.hotkey.label()),
            }
        }
    });
}

/// Remove every registered hotkey (on quit).
pub fn unregister_all() {
    ENTRIES.with_borrow_mut(|entries| {
        for e in entries.drain(..).filter(|e| !e.hotkey_ref.is_null()) {
            // SAFETY: a ref returned by RegisterEventHotKey, released once.
            unsafe { UnregisterEventHotKey(e.hotkey_ref) };
        }
    });
}
