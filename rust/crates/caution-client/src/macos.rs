//! AppKit services ported from caution's Objective-C shims (`*_darwin.m` / `*_darwin.go`).
//! All handles stay on the main thread.
#![allow(unused_unsafe)] // objc2-app-kit marks some of these methods safe and others unsafe, depending on version.

use block2::RcBlock;
use objc2::{
    define_class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, ProtocolObject},
    sel, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::*;
use objc2_foundation::{
    NSArray, NSBundle, NSData, NSDictionary, NSDistributedNotificationCenter, NSNotification,
    NSNotificationCenter, NSObject, NSObjectProtocol, NSOperationQueue, NSPoint, NSProcessInfo,
    NSRect, NSSize, NSString, NSURL,
};
use std::{cell::Cell, path::PathBuf, rc::Rc};

struct TargetState {
    pick: Box<dyn Fn(i64)>,
    status_pick: Box<dyn Fn(i64)>,
    quit: Box<dyn Fn(&str) -> bool>,
    quitting: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = TargetState]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(cautionPick:))]
        fn pick(&self, item: &NSMenuItem) {
            (self.ivars().pick)(unsafe { item.tag() } as i64);
        }

        #[unsafe(method(cautionStatusPick:))]
        fn status_pick(&self, item: &NSMenuItem) {
            (self.ivars().status_pick)(unsafe { item.tag() } as i64);
        }

        #[unsafe(method(cautionQuit:))]
        fn quit(&self, _: Option<&NSObject>) {
            if (self.ivars().quit)("") {
                self.ivars().quitting.set(true);
                unsafe {
                    NSApplication::sharedApplication(MainThreadMarker::new().unwrap())
                        .terminate(None);
                }
            }
        }

        #[unsafe(method(quit:reply:))]
        fn apple_quit(&self, event: &NSObject, _reply: &NSObject) {
            unsafe {
                let pid: Option<Retained<NSObject>> =
                    msg_send![event, attributeDescriptorForKeyword: 0x73706964u32];
                let mut name = [0u8; 33];
                if let Some(pid) = pid {
                    let pid: i32 = msg_send![&*pid, int32Value];
                    proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32);
                }
                let name = String::from_utf8_lossy(
                    &name[..name.iter().position(|&b| b == 0).unwrap_or(name.len())],
                );
                if !(self.ivars().quit)(&name) {
                    return;
                }
                self.ivars().quitting.set(true);
                let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
                app.terminate(None);
                // Wake the event loop if blocked in modal/wait (matches quit_darwin.m:24-27).
                let dummy: Option<Retained<NSEvent>> = msg_send![
                    objc2::class!(NSEvent),
                    otherEventWithType: NSEventType::ApplicationDefined,
                    location: NSPoint::new(0.0, 0.0),
                    modifierFlags: NSEventModifierFlags::empty(),
                    timestamp: 0.0f64,
                    windowNumber: 0isize,
                    context: std::ptr::null::<AnyObject>(),
                    subtype: 0i16,
                    data1: 0isize,
                    data2: 0isize
                ];
                if let Some(ev) = dummy {
                    app.postEvent_atStart(&ev, true);
                }
            }
        }
    }
);

#[link(name = "proc")]
extern "C" {
    fn proc_name(pid: i32, buffer: *mut std::ffi::c_void, size: u32) -> i32;
}

/// Owns action targets for both menus and the status item; callbacks never borrow the event loop.
pub struct Native {
    target: Retained<Target>,
    mtm: MainThreadMarker,
}

impl Native {
    pub fn new(pick: impl Fn(i64) + 'static, quit: impl Fn(&str) -> bool + 'static) -> Self {
        Self::with_status(pick, |_| {}, quit)
    }

    pub fn with_status(
        pick: impl Fn(i64) + 'static,
        status_pick: impl Fn(i64) + 'static,
        quit: impl Fn(&str) -> bool + 'static,
    ) -> Self {
        let mtm = MainThreadMarker::new().expect("AppKit requires the main thread");
        let allocated = Target::alloc(mtm).set_ivars(TargetState {
            pick: Box::new(pick),
            status_pick: Box::new(status_pick),
            quit: Box::new(quit),
            quitting: Cell::new(false),
        });
        let target = unsafe { msg_send![super(allocated), init] };
        Self { target, mtm }
    }

    pub fn process_name() -> String {
        NSProcessInfo::processInfo().processName().to_string()
    }

    pub fn quitting(&self) -> bool {
        self.target.ivars().quitting.get()
    }

    pub fn mark_quitting(&self) {
        self.target.ivars().quitting.set(true);
    }

    pub fn filter_quit(&self) {
        unsafe {
            let manager: Retained<NSObject> =
                msg_send![objc2::class!(NSAppleEventManager), sharedAppleEventManager];
            let _: () = msg_send![
                &*manager,
                setEventHandler: &*self.target,
                andSelector: sel!(quit:reply:),
                forEventClass: 0x61657674u32,
                andEventID: 0x71756974u32
            ];
        }
    }

    pub fn menu(&self, app: &str) -> (Retained<NSMenu>, Retained<NSMenu>) {
        unsafe {
            let root = NSMenu::new(self.mtm);
            let app_menu = NSMenu::initWithTitle(NSMenu::alloc(self.mtm), &NSString::from_str(app));
            let item = root.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str(app),
                None,
                &NSString::new(),
            );
            item.setSubmenu(Some(&app_menu));
            app_menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str(&format!("About {app}")),
                Some(sel!(orderFrontStandardAboutPanel:)),
                &NSString::new(),
            );
            app_menu.addItem(&NSMenuItem::separatorItem(self.mtm));
            (root, app_menu)
        }
    }

    pub fn app_tail(&self, menu: &NSMenu, app: &str) {
        unsafe {
            menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str(&format!("Hide {app}")),
                Some(sel!(hide:)),
                &NSString::from_str("h"),
            );
            let item = menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str("Hide Others"),
                Some(sel!(hideOtherApplications:)),
                &NSString::from_str("h"),
            );
            item.setKeyEquivalentModifierMask(
                NSEventModifierFlags::Command | NSEventModifierFlags::Option,
            );
            menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str("Show All"),
                Some(sel!(unhideAllApplications:)),
                &NSString::new(),
            );
            menu.addItem(&NSMenuItem::separatorItem(self.mtm));
            let item = menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str(&format!("Quit {app}")),
                Some(sel!(cautionQuit:)),
                &NSString::from_str("q"),
            );
            item.setTarget(Some(&self.target));
        }
    }

    pub fn submenu(&self, menu: &NSMenu, title: &str) -> Retained<NSMenu> {
        unsafe {
            let title = NSString::from_str(title);
            let sub = NSMenu::initWithTitle(NSMenu::alloc(self.mtm), &title);
            menu.addItemWithTitle_action_keyEquivalent(&title, None, &NSString::new())
                .setSubmenu(Some(&sub));
            sub
        }
    }

    pub fn item(
        &self,
        menu: &NSMenu,
        title: &str,
        key: &str,
        mods: NSEventModifierFlags,
        tag: i64,
        checked: bool,
        disabled: bool,
    ) {
        unsafe {
            let item = menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str(title),
                (!disabled).then_some(sel!(cautionPick:)),
                &NSString::from_str(key),
            );
            if !disabled {
                item.setTarget(Some(&self.target));
            }
            item.setTag(tag as isize);
            item.setKeyEquivalentModifierMask(mods);
            if checked {
                item.setState(NSControlStateValueOn);
            }
        }
    }

    /// Status menu item (matches `caution_status_add_item`: only `tag > 0` is clickable).
    pub fn status_item(&self, menu: &NSMenu, title: &str, tag: i64, checked: bool) {
        unsafe {
            let clickable = tag > 0;
            let item = menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str(title),
                clickable.then_some(sel!(cautionStatusPick:)),
                &NSString::new(),
            );
            if clickable {
                item.setTarget(Some(&self.target));
                item.setTag(tag as isize);
            }
            if checked {
                item.setState(NSControlStateValueOn);
            }
        }
    }

    pub fn separator(&self, menu: &NSMenu) {
        unsafe {
            menu.addItem(&NSMenuItem::separatorItem(self.mtm));
        }
    }

    pub fn install_menu(&self, menu: &NSMenu) {
        unsafe {
            NSApplication::sharedApplication(self.mtm).setMainMenu(Some(menu));
        }
    }

    pub fn perform(&self, menu: &NSMenu, tag: i64) -> bool {
        unsafe {
            for item in menu.itemArray().iter() {
                if item.tag() == tag as isize && item.action() == Some(sel!(cautionPick:)) {
                    menu.performActionForItemAtIndex(menu.indexOfItem(&item));
                    return true;
                }
                if let Some(sub) = item.submenu() {
                    if self.perform(&sub, tag) {
                        return true;
                    }
                }
            }
            false
        }
    }

    pub fn perform_main_menu(&self, tag: i64) -> bool {
        unsafe {
            let Some(menu) = NSApplication::sharedApplication(self.mtm).mainMenu() else {
                return false;
            };
            self.perform(&menu, tag)
        }
    }

    pub fn status(&self, title: &str, size: f64, image: Option<(&[u8], bool)>) -> Status {
        unsafe {
            let bar = NSStatusBar::systemStatusBar();
            let item = bar.statusItemWithLength(NSVariableStatusItemLength);
            let menu = NSMenu::new(self.mtm);
            let mut status = Status {
                item,
                menu,
                size: 0.0,
            };
            status.update(self.mtm, title, size, image);
            status
        }
    }

    /// Builds and installs the macOS main menu bar from protocol `MenuSpec`s
    /// (matches `menu_darwin.go:installMenu` 1:1).
    pub fn install_menu_specs(&self, menus: &[caution_proto::MenuSpec]) {
        let app_name = Self::process_name();
        let (root, app_menu) = self.menu(&app_name);
        fn add_items(native: &Native, menu: &NSMenu, items: &[caution_proto::MenuItem]) {
            for it in items {
                if it.sep {
                    native.separator(menu);
                } else if !it.items.is_empty() {
                    let sub = native.submenu(menu, &it.title);
                    add_items(native, &sub, &it.items);
                } else {
                    let (key, mods) = parse_menu_key(&it.key);
                    native.item(
                        menu,
                        &it.title,
                        &key,
                        mods,
                        it.id as i64,
                        it.checked,
                        it.disabled,
                    );
                }
            }
        }
        let mut has_app_items = false;
        for menu in menus {
            if menu.app && !menu.items.is_empty() {
                add_items(self, &app_menu, &menu.items);
                has_app_items = true;
            }
        }
        if has_app_items {
            self.separator(&app_menu);
        }
        self.app_tail(&app_menu, &app_name);
        for menu in menus {
            if menu.app {
                continue;
            }
            let sub = self.submenu(&root, &menu.title);
            add_items(self, &sub, &menu.items);
        }
        self.install_menu(&root);
    }

    /// Creates, updates in place, or removes the macOS status bar item from protocol `StatusSpec`
    /// (matches `status_darwin.go:installStatus` 1:1).
    pub fn apply_status_spec(
        &self,
        slot: &mut Option<Status>,
        spec: Option<&caution_proto::StatusSpec>,
    ) {
        let Some(spec) = spec else {
            *slot = None;
            return;
        };
        let image = (!spec.image.is_empty()).then_some((spec.image.as_slice(), spec.template));
        let status = match slot {
            Some(existing) => {
                existing.update(self.mtm, &spec.title, spec.size, image);
                existing
            }
            None => slot.insert(self.status(&spec.title, spec.size, image)),
        };
        if !spec.spans.is_empty() {
            let parts: Vec<(&str, u8)> = spec
                .spans
                .iter()
                .map(|sp| (sp.text.as_str(), status_tone(&sp.tone)))
                .collect();
            status.spans(&parts);
        }
        fn add_items(native: &Native, menu: &NSMenu, items: &[caution_proto::MenuItem]) {
            for it in items {
                if it.sep {
                    native.separator(menu);
                } else if !it.items.is_empty() {
                    let sub = native.submenu(menu, &it.title);
                    add_items(native, &sub, &it.items);
                } else {
                    native.status_item(menu, &it.title, it.id as i64, it.checked);
                }
            }
        }
        add_items(self, &status.menu, &spec.items);
    }
}

/// Parses a caution menu shortcut spec (e.g. `"cmd+shift+k"`, `"cmd+delete"`) into AppKit's
/// `keyEquivalent` string (including PUA function/arrow characters) and `NSEventModifierFlags`.
/// Matches `menu_darwin.go:parseMenuKey` 1:1.
pub fn parse_menu_key(spec: &str) -> (String, NSEventModifierFlags) {
    let Ok(combo) = caution_wire::menu_combo(spec) else {
        return (String::new(), NSEventModifierFlags::empty());
    };
    let mut key = combo.as_str();
    let mut mods = NSEventModifierFlags::empty();
    for (prefix, flag) in [
        ("cmd+", NSEventModifierFlags::Command),
        ("ctrl+", NSEventModifierFlags::Control),
        ("alt+", NSEventModifierFlags::Option),
        ("shift+", NSEventModifierFlags::Shift),
    ] {
        if let Some(rest) = key.strip_prefix(prefix) {
            key = rest;
            mods |= flag;
        }
    }
    let ch = match key {
        "space" => " ",
        "enter" => "\r",
        "tab" => "\t",
        "escape" => "\x1b",
        "backspace" => "\x08",
        "delete" => "\u{f728}",
        "up" => "\u{f700}",
        "down" => "\u{f701}",
        "left" => "\u{f702}",
        "right" => "\u{f703}",
        "home" => "\u{f729}",
        "end" => "\u{f72b}",
        "pageup" => "\u{f72c}",
        "pagedown" => "\u{f72d}",
        "f1" => "\u{f704}",
        "f2" => "\u{f705}",
        "f3" => "\u{f706}",
        "f4" => "\u{f707}",
        "f5" => "\u{f708}",
        "f6" => "\u{f709}",
        "f7" => "\u{f70a}",
        "f8" => "\u{f70b}",
        "f9" => "\u{f70c}",
        "f10" => "\u{f70d}",
        "f11" => "\u{f70e}",
        "f12" => "\u{f70f}",
        other => other,
    };
    (ch.to_string(), mods)
}

pub fn status_tone(tone: &str) -> u8 {
    match tone {
        "dim" => 1,
        "warn" => 2,
        "crit" => 3,
        _ => 0,
    }
}

pub struct Status {
    pub item: Retained<NSStatusItem>,
    pub menu: Retained<NSMenu>,
    pub size: f64,
}

impl Status {
    /// Updates an existing status item in place (avoids menu bar flicker, matching `status_darwin.m`).
    pub fn update(
        &mut self,
        mtm: MainThreadMarker,
        title: &str,
        size: f64,
        image: Option<(&[u8], bool)>,
    ) {
        unsafe {
            let size = if size > 0. {
                size
            } else {
                NSFont::menuBarFontOfSize(0.).pointSize()
            };
            self.size = size;
            if let Some(button) = self.item.button(mtm) {
                button.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(
                    size,
                    NSFontWeightRegular,
                )));
                button.setTitle(&NSString::from_str(title));
                let ns_image = image.and_then(|(bytes, template)| {
                    if bytes.is_empty() {
                        return None;
                    }
                    let img = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(bytes))?;
                    let s = img.size();
                    if s.height <= 0. {
                        return None;
                    }
                    img.setSize(NSSize::new(s.width * 18. / s.height, 18.));
                    img.setTemplate(template);
                    Some(img)
                });
                button.setImage(ns_image.as_deref());
                if ns_image.is_some() {
                    button.setImagePosition(NSCellImagePosition::ImageLeft);
                }
            }
            let menu = NSMenu::new(mtm);
            self.item.setMenu(Some(&menu));
            self.menu = menu;
        }
    }

    pub fn spans(&self, parts: &[(&str, u8)]) {
        unsafe {
            use objc2_foundation::{NSAttributedString, NSMutableAttributedString};
            let text = NSMutableAttributedString::new();
            for (text_part, tone) in parts {
                let (color, weight) = match tone {
                    1 => (NSColor::secondaryLabelColor(), NSFontWeightRegular),
                    2 => (NSColor::systemOrangeColor(), NSFontWeightMedium),
                    3 => (NSColor::systemRedColor(), NSFontWeightMedium),
                    _ => (NSColor::labelColor(), NSFontWeightMedium),
                };
                let font = NSFont::monospacedDigitSystemFontOfSize_weight(self.size, weight);
                let attrs = NSDictionary::from_slices(
                    &[NSFontAttributeName, NSForegroundColorAttributeName],
                    &[&*font as &AnyObject, &*color as &AnyObject],
                );
                let part: Retained<NSAttributedString> = msg_send![
                    NSAttributedString::alloc(),
                    initWithString: &*NSString::from_str(text_part),
                    attributes: &*attrs
                ];
                text.appendAttributedString(&part);
            }
            if let Some(button) = self.item.button(MainThreadMarker::new().unwrap()) {
                button.setAttributedTitle(&text);
            }
        }
    }
}

impl Drop for Status {
    fn drop(&mut self) {
        unsafe {
            NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
        }
    }
}

/// Pure state machine matching Go's `dockHider` (`status_darwin.go:99-137`): switches to
/// `Accessory` activation policy only after the active app has resigned, so focus returns to the
/// previously active macOS application.
pub struct DockHider {
    pending: bool,
}

impl Default for DockHider {
    fn default() -> Self {
        Self::new()
    }
}

impl DockHider {
    pub const fn new() -> Self {
        Self { pending: false }
    }

    pub fn hide_with(
        &mut self,
        is_active: impl FnOnce() -> bool,
        hide_app: impl FnOnce(),
        set_accessory_fn: impl FnOnce(bool),
    ) {
        if !is_active() {
            set_accessory_fn(true);
            return;
        }
        self.pending = true;
        hide_app();
    }

    pub fn resigned_with(&mut self, set_accessory_fn: impl FnOnce(bool)) {
        if self.pending {
            self.pending = false;
            set_accessory_fn(true);
        }
    }

    pub fn show_with(&mut self, set_accessory_fn: impl FnOnce(bool)) {
        self.pending = false;
        set_accessory_fn(false);
    }

    pub fn hide(&mut self) {
        self.hide_with(active, hide, set_accessory);
    }

    pub fn resigned(&mut self) {
        self.resigned_with(set_accessory);
    }

    pub fn show(&mut self) {
        self.show_with(set_accessory);
    }
}

#[derive(Clone, Copy)]
enum CenterKind {
    Default,
    Distributed,
    Workspace,
}

/// Lifetime-scoped notification observers: removes each token from its originating notification
/// center before the callback captures are dropped.
pub struct Observers {
    tokens: Vec<(CenterKind, Retained<ProtocolObject<dyn NSObjectProtocol>>)>,
}

impl Default for Observers {
    fn default() -> Self {
        Self { tokens: Vec::new() }
    }
}

impl Observers {
    pub fn extend(&mut self, mut other: Observers) {
        self.tokens.append(&mut other.tokens);
    }
}

impl Drop for Observers {
    fn drop(&mut self) {
        unsafe {
            for (kind, token) in &self.tokens {
                match kind {
                    CenterKind::Default => {
                        let center = NSNotificationCenter::defaultCenter();
                        let _: () = msg_send![&*center, removeObserver: &**token];
                    }
                    CenterKind::Distributed => {
                        let center = NSDistributedNotificationCenter::defaultCenter();
                        let _: () = msg_send![&*center, removeObserver: &**token];
                    }
                    CenterKind::Workspace => {
                        let center = NSWorkspace::sharedWorkspace().notificationCenter();
                        let _: () = msg_send![&*center, removeObserver: &**token];
                    }
                }
            }
        }
    }
}

pub fn watch_window(
    window: &NSWindow,
    style: ToolbarStyle,
    changed: impl Fn(bool) + 'static,
) -> Observers {
    unsafe {
        let center = NSNotificationCenter::defaultCenter();
        let callback = Rc::new(changed);
        let mut tokens = Vec::new();
        for (name, enter) in [
            (NSWindowWillEnterFullScreenNotification, true),
            (NSWindowDidExitFullScreenNotification, false),
        ] {
            let retained = Retained::retain(window as *const NSWindow as *mut NSWindow).unwrap();
            let cb = callback.clone();
            let block = RcBlock::new(move |_: std::ptr::NonNull<NSNotification>| {
                if enter {
                    retained.setToolbar(None);
                } else {
                    apply_toolbar(&retained, style);
                }
                cb(enter);
            });
            let token = center.addObserverForName_object_queue_usingBlock(
                Some(name),
                Some(window),
                None,
                &block,
            );
            tokens.push((CenterKind::Default, token));
        }
        Observers { tokens }
    }
}

/// Watches system dark-mode and reduced-motion changes (matches `platform_darwin.m:39-53`).
pub fn watch_system(changed: impl Fn() + 'static) -> Observers {
    unsafe {
        let main = NSOperationQueue::mainQueue();
        let cb = Rc::new(changed);
        let mut tokens = Vec::new();

        {
            let cb = cb.clone();
            let block = RcBlock::new(move |_: std::ptr::NonNull<NSNotification>| cb());
            let dist = NSDistributedNotificationCenter::defaultCenter();
            let token = dist.addObserverForName_object_queue_usingBlock(
                Some(&NSString::from_str("AppleInterfaceThemeChangedNotification")),
                None,
                Some(&main),
                &block,
            );
            tokens.push((CenterKind::Distributed, token));
        }
        {
            let cb = cb.clone();
            let block = RcBlock::new(move |_: std::ptr::NonNull<NSNotification>| cb());
            let ws = NSWorkspace::sharedWorkspace().notificationCenter();
            let token = ws.addObserverForName_object_queue_usingBlock(
                Some(NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
                None,
                Some(&main),
                &block,
            );
            tokens.push((CenterKind::Workspace, token));
        }

        Observers { tokens }
    }
}

/// Watches `NSApplicationDidResignActiveNotification` for `DockHider::resigned` (`status_darwin.m`).
pub fn watch_app_resign(resigned: impl Fn() + 'static) -> Observers {
    unsafe {
        let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
        let center = NSNotificationCenter::defaultCenter();
        let block = RcBlock::new(move |_: std::ptr::NonNull<NSNotification>| resigned());
        let token = center.addObserverForName_object_queue_usingBlock(
            Some(NSApplicationDidResignActiveNotification),
            Some(&app),
            None,
            &block,
        );
        Observers {
            tokens: vec![(CenterKind::Default, token)],
        }
    }
}

/// Posts a macOS user notification via `UNUserNotificationCenter`, guarded by bundle identifier
/// check so unbundled runs (`cargo run`) never abort (matches `platform_darwin.m:9-28`).
pub fn notify(title: &str, body: &str) {
    unsafe {
        if NSBundle::mainBundle().bundleIdentifier().is_none() {
            return;
        }
        let Some(center_cls) = AnyClass::get(c"UNUserNotificationCenter") else {
            return;
        };
        let Some(content_cls) = AnyClass::get(c"UNMutableNotificationContent") else {
            return;
        };
        let Some(req_cls) = AnyClass::get(c"UNNotificationRequest") else {
            return;
        };
        let Some(uuid_cls) = AnyClass::get(c"NSUUID") else {
            return;
        };
        let center: Retained<AnyObject> = msg_send![center_cls, currentNotificationCenter];
        let title_str = NSString::from_str(title);
        let body_str = NSString::from_str(body);
        let center_for_block = center.clone();
        // UNAuthorizationOptionAlert = 1 << 2 = 4
        let block = RcBlock::new(move |granted: objc2::runtime::Bool, _err: *mut AnyObject| {
            if !granted.as_bool() {
                return;
            }
            let content: Retained<AnyObject> = msg_send![msg_send![content_cls, alloc], init];
            let _: () = msg_send![&*content, setTitle: &*title_str];
            let _: () = msg_send![&*content, setBody: &*body_str];
            let uuid: Retained<AnyObject> = msg_send![uuid_cls, UUID];
            let id: Retained<NSString> = msg_send![&*uuid, UUIDString];
            let req: Retained<AnyObject> = msg_send![
                req_cls,
                requestWithIdentifier: &*id,
                content: &*content,
                trigger: std::ptr::null::<AnyObject>()
            ];
            let _: () = msg_send![
                &*center_for_block,
                addNotificationRequest: &*req,
                withCompletionHandler: std::ptr::null::<AnyObject>()
            ];
        });
        let _: () = msg_send![
            &*center,
            requestAuthorizationWithOptions: 4usize,
            completionHandler: &*block
        ];
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolbarStyle {
    #[default]
    None,
    Compact,
    Unified,
}

impl ToolbarStyle {
    /// Matches Go's `titlebar_darwin.go:applyCustomTitlebar` (`"compact"` -> Compact,
    /// `"tall"` / `"unified"` -> Unified).
    pub fn parse(style: &str) -> Self {
        match style {
            "compact" => Self::Compact,
            "tall" | "unified" => Self::Unified,
            _ => Self::None,
        }
    }
}

pub fn apply_toolbar(window: &NSWindow, style: ToolbarStyle) {
    unsafe {
        if matches!(style, ToolbarStyle::None) {
            return;
        }
        let mtm = MainThreadMarker::new().unwrap();
        let toolbar = NSToolbar::initWithIdentifier(
            NSToolbar::alloc(mtm),
            &NSString::from_str("caution-chrome"),
        );
        window.setToolbar(Some(&toolbar));
        window.setToolbarStyle(if matches!(style, ToolbarStyle::Unified) {
            NSWindowToolbarStyle::Unified
        } else {
            NSWindowToolbarStyle::UnifiedCompact
        });
        window.setTitlebarSeparatorStyle(NSTitlebarSeparatorStyle::None);
    }
}

pub fn custom_titlebar(window: &NSWindow, style: ToolbarStyle, width: f64, height: f64) {
    unsafe {
        window.setStyleMask(window.styleMask() | NSWindowStyleMask::FullSizeContentView);
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        apply_toolbar(window, style);
        let Some(screen) = window
            .screen()
            .or_else(|| NSScreen::mainScreen(MainThreadMarker::new().unwrap()))
        else {
            return;
        };
        let vis = screen.visibleFrame();
        let f = window.frame();
        let width = width.min(vis.size.width);
        let height = height.min(vis.size.height);
        let top = (f.origin.y + f.size.height).min(vis.origin.y + vis.size.height);
        let x = f
            .origin
            .x
            .min(vis.origin.x + vis.size.width - width)
            .max(vis.origin.x);
        let y = (top - height).max(vis.origin.y);
        window.setFrame_display(
            NSRect::new(NSPoint::new(x, y), NSSize::new(width, height)),
            false,
        );
    }
}

pub fn clipboard_png() -> Option<Vec<u8>> {
    crate::platform::drain_pool(|| unsafe {
        let pb = NSPasteboard::generalPasteboard();
        if pb
            .availableTypeFromArray(&NSArray::from_slice(&[NSPasteboardTypeFileURL]))
            .is_some()
        {
            return None;
        }
        let png = pb.dataForType(NSPasteboardTypePNG).or_else(|| {
            let tiff = pb.dataForType(NSPasteboardTypeTIFF)?;
            let rep = NSBitmapImageRep::imageRepWithData(&tiff)?;
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
        })?;
        Some(png.to_vec())
    })
}

pub fn clipboard_text() -> String {
    crate::platform::drain_pool(|| unsafe {
        NSPasteboard::generalPasteboard()
            .stringForType(NSPasteboardTypeString)
            .map(|s| s.to_string())
            .unwrap_or_default()
    })
}

pub fn set_clipboard_text(text: &str) {
    crate::platform::drain_pool(|| unsafe {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        let _ = pb.setString_forType(&NSString::from_str(text), NSPasteboardTypeString);
    })
}

pub fn dark() -> bool {
    unsafe {
        let defaults = objc2_foundation::NSUserDefaults::standardUserDefaults();
        defaults
            .stringForKey(&NSString::from_str("AppleInterfaceStyle"))
            .is_some_and(|s| s.to_string() == "Dark")
    }
}

pub fn set_badge(text: &str) {
    unsafe {
        let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
        let label = NSString::from_str(text);
        app.dockTile()
            .setBadgeLabel(if text.is_empty() { None } else { Some(&label) });
    }
}

pub fn hide() {
    unsafe {
        NSApplication::sharedApplication(MainThreadMarker::new().unwrap()).hide(None);
    }
}

pub fn set_accessory(on: bool) {
    unsafe {
        NSApplication::sharedApplication(MainThreadMarker::new().unwrap()).setActivationPolicy(
            if on {
                NSApplicationActivationPolicy::Accessory
            } else {
                NSApplicationActivationPolicy::Regular
            },
        );
    }
}

pub fn background() {
    unsafe {
        NSApplication::sharedApplication(MainThreadMarker::new().unwrap())
            .setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    }
}

pub fn active() -> bool {
    unsafe { NSApplication::sharedApplication(MainThreadMarker::new().unwrap()).isActive() }
}

pub fn show(window: &NSWindow) {
    unsafe {
        let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
        app.unhideWithoutActivation();
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        window.makeKeyAndOrderFront(None);
    }
}

pub fn order_out(window: &NSWindow) {
    unsafe {
        window.orderOut(None);
    }
}

#[derive(Default)]
pub struct FileDialog {
    pub save: bool,
    pub title: String,
    pub name: String,
    pub types: Vec<String>,
    pub folders: bool,
    pub multiple: bool,
}

pub fn file_dialog(
    window: &NSWindow,
    options: FileDialog,
    done: impl Fn(Vec<PathBuf>, bool) + 'static,
) {
    unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        let panel: Retained<NSSavePanel> = if options.save {
            let p = NSSavePanel::savePanel(mtm);
            if !options.name.is_empty() {
                p.setNameFieldStringValue(&NSString::from_str(&options.name));
            }
            p
        } else {
            let p = NSOpenPanel::openPanel(mtm);
            p.setCanChooseFiles(!options.folders);
            p.setCanChooseDirectories(options.folders);
            p.setCanCreateDirectories(options.folders);
            p.setAllowsMultipleSelection(options.multiple);
            Retained::cast_unchecked(p)
        };
        if !options.title.is_empty() {
            panel.setMessage(Some(&NSString::from_str(&options.title)));
        }
        if !options.types.is_empty() && !options.folders {
            let types: Vec<_> = options
                .types
                .iter()
                .map(|s| NSString::from_str(s))
                .collect();
            #[allow(deprecated)]
            panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&types)));
        }
        let retained = panel.clone();
        let save = options.save;
        let block = RcBlock::new(move |response: isize| {
            let mut paths = Vec::new();
            if response == NSModalResponseOK {
                let urls: Vec<Retained<NSURL>> = if save {
                    retained.URL().into_iter().collect()
                } else {
                    let open: &NSOpenPanel =
                        &*(&*retained as *const NSSavePanel as *const NSOpenPanel);
                    open.URLs().to_vec()
                };
                for url in urls {
                    if let Some(path) = url.path() {
                        paths.push(PathBuf::from(path.to_string()));
                    }
                }
            }
            done(paths, response == NSModalResponseOK);
        });
        #[allow(deprecated)]
        NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
        if window.isVisible() {
            panel.beginSheetModalForWindow_completionHandler(window, &block);
        } else {
            panel.beginWithCompletionHandler(&block);
        }
    }
}

/// Convert winit's borrowed NSView handle to a retained window, scoped to the main thread.
pub fn window(window: &winit::window::Window) -> Option<Retained<NSWindow>> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if MainThreadMarker::new().is_none() {
        return None;
    }
    let RawWindowHandle::AppKit(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    unsafe {
        let view = &*handle.ns_view.cast::<NSView>().as_ptr();
        view.window()
    }
}

/// Initial visibility plus notifications, matching `NSWindowOcclusionStateVisible`.
pub fn watch_occlusion(window: &NSWindow, changed: impl Fn(bool) + 'static) -> (bool, Observers) {
    unsafe {
        let visible = window
            .occlusionState()
            .contains(NSWindowOcclusionState::Visible);
        let retained = Retained::retain(window as *const NSWindow as *mut NSWindow).unwrap();
        let block = RcBlock::new(move |_: std::ptr::NonNull<NSNotification>| {
            changed(
                retained
                    .occlusionState()
                    .contains(NSWindowOcclusionState::Visible),
            )
        });
        let center = NSNotificationCenter::defaultCenter();
        let token = center.addObserverForName_object_queue_usingBlock(
            Some(NSWindowDidChangeOcclusionStateNotification),
            Some(window),
            None,
            &block,
        );
        (
            visible,
            Observers {
                tokens: vec![(CenterKind::Default, token)],
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_key_parsing() {
        assert_eq!(
            parse_menu_key("cmd+k"),
            ("k".into(), NSEventModifierFlags::Command)
        );
        assert_eq!(
            parse_menu_key("cmd+shift+delete"),
            (
                "\u{f728}".into(),
                NSEventModifierFlags::Command | NSEventModifierFlags::Shift
            )
        );
        assert_eq!(
            parse_menu_key("ctrl+alt+f12"),
            (
                "\u{f70f}".into(),
                NSEventModifierFlags::Control | NSEventModifierFlags::Option
            )
        );
        assert_eq!(
            parse_menu_key("bad+key+combo+invalid"),
            (String::new(), NSEventModifierFlags::empty())
        );
    }

    #[test]
    fn toolbar_style_parse() {
        assert_eq!(ToolbarStyle::parse("compact"), ToolbarStyle::Compact);
        assert_eq!(ToolbarStyle::parse("tall"), ToolbarStyle::Unified);
        assert_eq!(ToolbarStyle::parse("unified"), ToolbarStyle::Unified);
        assert_eq!(ToolbarStyle::parse(""), ToolbarStyle::None);
    }

    #[test]
    fn dock_hider_state_machine() {
        use std::cell::RefCell;
        let mut hider = DockHider::new();
        let calls = RefCell::new(Vec::new());
        let push = |s: &'static str| calls.borrow_mut().push(s);
        // When inactive, immediately becomes accessory without hiding app.
        hider.hide_with(|| false, || push("hide"), |on| push(if on { "acc:1" } else { "acc:0" }));
        assert_eq!(*calls.borrow(), vec!["acc:1"]);

        // When active, hides app first and waits for resigned notification.
        calls.borrow_mut().clear();
        hider.hide_with(|| true, || push("hide"), |on| push(if on { "acc:1" } else { "acc:0" }));
        assert_eq!(*calls.borrow(), vec!["hide"]);
        hider.resigned_with(|on| push(if on { "acc:1" } else { "acc:0" }));
        assert_eq!(*calls.borrow(), vec!["hide", "acc:1"]);
        // Duplicate resign does nothing.
        hider.resigned_with(|on| push(if on { "acc:1" } else { "acc:0" }));
        assert_eq!(*calls.borrow(), vec!["hide", "acc:1"]);

        // Show clears pending and restores Regular policy.
        calls.borrow_mut().clear();
        hider.hide_with(|| true, || push("hide"), |_| push("acc"));
        hider.show_with(|on| push(if on { "acc:1" } else { "acc:0" }));
        hider.resigned_with(|_| push("late"));
        assert_eq!(*calls.borrow(), vec!["hide", "acc:0"]);
    }
}
