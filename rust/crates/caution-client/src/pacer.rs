//! Common-mode macOS timer (`CFRunLoopTimer` + `CFRunLoopPerformBlock` kick, matching Go's
//! `terminal/pacer/pacer_darwin.c`) and CoreVideo `CVDisplayLink` refresh wakeups.
//!
//! AppKit live-resize and menu tracking hold the main thread inside a modal run loop
//! (`NSEventTrackingRunLoopMode`). Timers and blocks in `kCFRunLoopCommonModes` still fire there;
//! callers trigger `window.request_redraw()` (never re-entering `&mut Client` directly).

#[cfg(target_os = "macos")]
mod native {
    use block2::RcBlock;
    use std::{
        ffi::c_void,
        ptr,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Weak,
        },
        time::Duration,
    };

    type Ref = *const c_void;

    #[repr(C)]
    struct Context {
        version: isize,
        info: *mut c_void,
        retain: Option<unsafe extern "C" fn(*const c_void) -> *const c_void>,
        release: Option<unsafe extern "C" fn(*const c_void)>,
        description: Option<unsafe extern "C" fn(*const c_void) -> Ref>,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFRunLoopCommonModes: Ref;
        static kCFRunLoopDefaultMode: Ref;
        fn CFRunLoopGetMain() -> Ref;
        fn CFRunLoopCopyCurrentMode(r: Ref) -> Ref;
        fn CFEqual(a: Ref, b: Ref) -> u8;
        fn CFRelease(r: Ref);
        fn CFAbsoluteTimeGetCurrent() -> f64;
        fn CFRunLoopTimerCreate(
            a: Ref,
            fire: f64,
            interval: f64,
            flags: usize,
            order: isize,
            callback: unsafe extern "C" fn(Ref, *mut c_void),
            context: *mut Context,
        ) -> Ref;
        fn CFRunLoopAddTimer(r: Ref, t: Ref, mode: Ref);
        fn CFRunLoopTimerSetTolerance(t: Ref, tolerance: f64);
        fn CFRunLoopTimerSetNextFireDate(t: Ref, date: f64);
        fn CFRunLoopTimerInvalidate(t: Ref);
        fn CFRunLoopPerformBlock(r: Ref, mode: Ref, block: *const c_void);
        fn CFRunLoopWakeUp(r: Ref);
    }

    struct Inner {
        callback: Box<dyn Fn(bool) + Send + Sync>,
        kick_queued: AtomicBool,
    }

    fn run_callback(inner: &Inner) {
        let nested = unsafe {
            let mode = CFRunLoopCopyCurrentMode(CFRunLoopGetMain());
            let nested = !mode.is_null() && CFEqual(mode, kCFRunLoopDefaultMode) == 0;
            if !mode.is_null() {
                CFRelease(mode);
            }
            nested
        };
        // Never unwind through a CoreFoundation callback or block.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (inner.callback)(nested)));
    }

    unsafe extern "C" fn retain_ctx(info: *const c_void) -> *const c_void {
        Arc::increment_strong_count(info as *const Inner);
        info
    }

    unsafe extern "C" fn release_ctx(info: *const c_void) {
        Arc::decrement_strong_count(info as *const Inner);
    }

    unsafe extern "C" fn fire(_: Ref, info: *mut c_void) {
        let inner = &*(info as *const Inner);
        run_callback(inner);
    }

    /// Thread-safe handle that schedules a coalesced `kCFRunLoopCommonModes` block on the main
    /// run loop (Go's `pacer.Kick`), so wakes from background threads reach modal loops too.
    #[derive(Clone)]
    pub struct Kick(Weak<Inner>);

    impl Kick {
        pub fn kick(&self) {
            let Some(inner) = self.0.upgrade() else {
                return;
            };
            if inner.kick_queued.swap(true, Ordering::AcqRel) {
                return;
            }
            let weak = Arc::downgrade(&inner);
            let block = RcBlock::new(move || {
                if let Some(inner) = weak.upgrade() {
                    inner.kick_queued.store(false, Ordering::Release);
                    run_callback(&inner);
                }
            });
            unsafe {
                let main = CFRunLoopGetMain();
                let block_ptr: *const block2::Block<dyn Fn()> = &*block;
                CFRunLoopPerformBlock(main, kCFRunLoopCommonModes, block_ptr.cast());
                CFRunLoopWakeUp(main);
            }
        }
    }

    pub struct Pacer {
        timer: Ref,
        inner: Arc<Inner>,
        _main_thread: std::marker::PhantomData<std::rc::Rc<()>>,
    }

    impl Pacer {
        pub fn new(callback: impl Fn(bool) + Send + Sync + 'static) -> Self {
            assert!(
                objc2::MainThreadMarker::new().is_some(),
                "pacer must be installed on the main thread"
            );
            let inner = Arc::new(Inner {
                callback: Box::new(callback),
                kick_queued: AtomicBool::new(false),
            });
            let mut context = Context {
                version: 0,
                info: Arc::as_ptr(&inner) as *mut c_void,
                retain: Some(retain_ctx),
                release: Some(release_ctx),
                description: None,
            };
            unsafe {
                let timer = CFRunLoopTimerCreate(
                    ptr::null(),
                    CFAbsoluteTimeGetCurrent() + 1e9,
                    1e9,
                    0,
                    0,
                    fire,
                    &mut context,
                );
                assert!(!timer.is_null());
                CFRunLoopTimerSetTolerance(timer, 0.004);
                CFRunLoopAddTimer(CFRunLoopGetMain(), timer, kCFRunLoopCommonModes);
                Self {
                    timer,
                    inner,
                    _main_thread: std::marker::PhantomData,
                }
            }
        }

        pub fn kicker(&self) -> Kick {
            Kick(Arc::downgrade(&self.inner))
        }

        pub fn arm(&self, delay: Duration) {
            unsafe {
                CFRunLoopTimerSetNextFireDate(
                    self.timer,
                    CFAbsoluteTimeGetCurrent() + delay.as_secs_f64(),
                );
            }
        }

        pub fn idle(&self) {
            self.arm(Duration::from_secs(1_000_000_000));
        }

        pub fn kick(&self) {
            self.kicker().kick();
        }
    }

    impl Drop for Pacer {
        fn drop(&mut self) {
            unsafe {
                CFRunLoopTimerInvalidate(self.timer);
                CFRelease(self.timer);
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use native::{Kick, Pacer};

#[cfg(not(target_os = "macos"))]
#[derive(Clone, Default)]
pub struct Kick;

#[cfg(not(target_os = "macos"))]
impl Kick {
    pub fn kick(&self) {}
}

#[cfg(not(target_os = "macos"))]
pub struct Pacer;

#[cfg(not(target_os = "macos"))]
impl Pacer {
    pub fn new(_: impl Fn(bool) + Send + Sync + 'static) -> Self {
        Self
    }
    pub fn kicker(&self) -> Kick {
        Kick
    }
    pub fn arm(&self, _: std::time::Duration) {}
    pub fn idle(&self) {}
    pub fn kick(&self) {}
}

/// Hardware refresh wakeups. The CoreVideo callback never touches AppKit or client state.
#[cfg(target_os = "macos")]
mod display {
    use std::{
        ffi::c_void,
        ptr,
        sync::atomic::{AtomicBool, Ordering},
    };
    type Link = *mut c_void;
    type Callback =
        unsafe extern "C" fn(Link, *const c_void, *const c_void, u64, *mut u64, *mut c_void) -> i32;
    #[link(name = "CoreVideo", kind = "framework")]
    extern "C" {
        fn CVDisplayLinkCreateWithActiveCGDisplays(out: *mut Link) -> i32;
        fn CVDisplayLinkSetOutputCallback(
            link: Link,
            callback: Callback,
            context: *mut c_void,
        ) -> i32;
        fn CVDisplayLinkStart(link: Link) -> i32;
        fn CVDisplayLinkStop(link: Link) -> i32;
        fn CVDisplayLinkRelease(link: Link);
    }
    struct Context {
        wake: Box<dyn Fn() + Send + Sync>,
        queued: AtomicBool,
    }
    pub struct DisplayLink {
        link: Link,
        context: Box<Context>,
        running: bool,
    }
    unsafe extern "C" fn fire(
        _: Link,
        _: *const c_void,
        _: *const c_void,
        _: u64,
        _: *mut u64,
        info: *mut c_void,
    ) -> i32 {
        let context = &*(info as *const Context);
        if !context.queued.swap(true, Ordering::AcqRel) {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (context.wake)()));
        }
        0
    }
    impl DisplayLink {
        pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Option<Self> {
            unsafe {
                let mut link = ptr::null_mut();
                if CVDisplayLinkCreateWithActiveCGDisplays(&mut link) != 0 {
                    return None;
                }
                let mut context = Box::new(Context {
                    wake: Box::new(wake),
                    queued: AtomicBool::new(false),
                });
                if CVDisplayLinkSetOutputCallback(
                    link,
                    fire,
                    (&mut *context as *mut Context).cast(),
                ) != 0
                {
                    CVDisplayLinkRelease(link);
                    return None;
                }
                Some(Self {
                    link,
                    context,
                    running: false,
                })
            }
        }
        pub fn set_active(&mut self, on: bool) {
            if on == self.running {
                return;
            }
            unsafe {
                if on {
                    self.running = CVDisplayLinkStart(self.link) == 0;
                } else {
                    CVDisplayLinkStop(self.link);
                    self.running = false;
                    self.acknowledge();
                }
            }
        }
        pub fn is_running(&self) -> bool {
            self.running
        }
        pub fn acknowledge(&self) {
            self.context.queued.store(false, Ordering::Release);
        }
    }
    impl Drop for DisplayLink {
        fn drop(&mut self) {
            // Stop and release BEFORE `self.context` is dropped.
            self.set_active(false);
            unsafe {
                CVDisplayLinkRelease(self.link);
            }
        }
    }
}
#[cfg(target_os = "macos")]
pub use display::DisplayLink;
