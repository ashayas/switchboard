//! WindowServer death notification. The registration and cancellation belong to this handle.
#[cfg(target_os = "macos")]
mod native {
    use std::{
        ffi::c_void,
        io,
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
        sync::Arc,
        thread::{self, JoinHandle},
    };
    #[link(name = "proc")]
    extern "C" {
        fn proc_listpids(kind: u32, info: u32, buffer: *mut c_void, size: i32) -> i32;
        fn proc_name(pid: i32, buffer: *mut c_void, size: u32) -> i32;
    }
    pub struct Watch {
        queue: Arc<OwnedFd>,
        thread: Option<JoinHandle<()>>,
    }
    impl Watch {
        pub fn install(lost: impl FnOnce() + Send + 'static) -> io::Result<Option<Self>> {
            unsafe {
                let bytes = proc_listpids(1, 0, std::ptr::null_mut(), 0);
                if bytes <= 0 {
                    return Ok(None);
                }
                let mut pids = vec![0i32; bytes as usize / 4 + 32];
                let n = proc_listpids(1, 0, pids.as_mut_ptr().cast(), (pids.len() * 4) as i32);
                if n <= 0 {
                    return Ok(None);
                }
                let pid = pids[..n as usize / 4].iter().copied().find(|&pid| {
                    let mut name = [0u8; 64];
                    let n = proc_name(pid, name.as_mut_ptr().cast(), 64);
                    n > 0 && &name[..n as usize] == b"WindowServer"
                });
                let Some(pid) = pid else {
                    return Ok(None);
                };
                let fd = libc::kqueue();
                if fd < 0 {
                    return Err(io::Error::last_os_error());
                }
                let queue = Arc::new(OwnedFd::from_raw_fd(fd));
                let mut events: [libc::kevent; 2] = std::mem::zeroed();
                events[0].ident = pid as usize;
                events[0].filter = libc::EVFILT_PROC;
                events[0].flags = libc::EV_ADD | libc::EV_ONESHOT;
                events[0].fflags = libc::NOTE_EXIT;
                events[1].ident = 1;
                events[1].filter = libc::EVFILT_USER;
                events[1].flags = libc::EV_ADD | libc::EV_CLEAR;
                if libc::kevent(
                    fd,
                    events.as_ptr(),
                    2,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null(),
                ) < 0
                {
                    let err = io::Error::last_os_error();
                    if err.raw_os_error() == Some(libc::ESRCH) {
                        lost();
                        return Ok(None);
                    }
                    return Err(err);
                }
                let shared = queue.clone();
                let thread = thread::spawn(move || {
                    let mut out: libc::kevent = std::mem::zeroed();
                    loop {
                        let n = libc::kevent(
                            shared.as_raw_fd(),
                            std::ptr::null(),
                            0,
                            &mut out,
                            1,
                            std::ptr::null(),
                        );
                        if n < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                            continue;
                        }
                        if n > 0 && out.filter == libc::EVFILT_PROC {
                            lost();
                        }
                        break;
                    }
                });
                Ok(Some(Self {
                    queue,
                    thread: Some(thread),
                }))
            }
        }
    }
    impl Drop for Watch {
        fn drop(&mut self) {
            unsafe {
                let mut event: libc::kevent = std::mem::zeroed();
                event.ident = 1;
                event.filter = libc::EVFILT_USER;
                event.fflags = libc::NOTE_TRIGGER;
                libc::kevent(
                    self.queue.as_raw_fd(),
                    &event,
                    1,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null(),
                );
            }
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }
}
#[cfg(target_os = "macos")]
pub use native::Watch;
