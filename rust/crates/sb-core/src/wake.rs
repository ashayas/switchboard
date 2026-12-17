//! Port of wake.go: notice the machine waking from sleep or changing networks.

use crate::hub::Hub;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// The watcher's tick.
pub const WAKE_TICK: Duration = Duration::from_secs(5);

/// True when more than six ticks passed on the wall clock between two samples.
/// Takes `SystemTime` (wall clock), matching Go's `Round(0)` which strips the
/// monotonic reading so a suspend counts.
pub fn slept(last: SystemTime, now: SystemTime, tick: Duration) -> bool {
    match now.duration_since(last) {
        Ok(d) => d > tick * 6,
        Err(_) => false,
    }
}

/// Non-loopback, non-link-local interface addresses as "ip/prefix", sorted.
pub fn local_addrs() -> Vec<String> {
    let mut out = Vec::new();
    // SAFETY: getifaddrs/freeifaddrs pair; we only read the list while it is alive.
    unsafe {
        let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut head) != 0 {
            return out;
        }
        let mut cur = head;
        while !cur.is_null() {
            let ifa = &*cur;
            cur = ifa.ifa_next;
            if ifa.ifa_addr.is_null() {
                continue;
            }
            let fam = (*ifa.ifa_addr).sa_family as i32;
            let s = if fam == libc::AF_INET {
                let a = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                let ip = std::net::Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr));
                let bits = if ifa.ifa_netmask.is_null() {
                    32
                } else {
                    let m = &*(ifa.ifa_netmask as *const libc::sockaddr_in);
                    u32::from_be(m.sin_addr.s_addr).count_ones()
                };
                format!("{ip}/{bits}")
            } else if fam == libc::AF_INET6 {
                let a = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                let ip = std::net::Ipv6Addr::from(a.sin6_addr.s6_addr);
                let bits = if ifa.ifa_netmask.is_null() {
                    128
                } else {
                    let m = &*(ifa.ifa_netmask as *const libc::sockaddr_in6);
                    m.sin6_addr.s6_addr.iter().map(|b| b.count_ones()).sum()
                };
                format!("{ip}/{bits}")
            } else {
                continue;
            };
            if !s.starts_with("127.") && !s.starts_with("::1") && !s.starts_with("fe80:") {
                out.push(s);
            }
        }
        libc::freeifaddrs(head);
    }
    out.sort();
    out
}

impl Hub {
    /// Go `Hub.watchWake`: polls wall clock and interface addresses every `WAKE_TICK`
    /// and calls `reconnect_all` when the machine wakes from sleep or changes networks.
    pub fn watch_wake(self: &Arc<Self>) {
        self.watch_wake_with(WAKE_TICK, |h| h.reconnect_all());
    }

    /// Testable core of `watch_wake`: runs `on_wake` whenever `slept` or interface
    /// addresses change; stops when the `Hub` is dropped.
    pub fn watch_wake_with(self: &Arc<Self>, tick: Duration, on_wake: impl Fn(&Arc<Hub>) + Send + Sync + 'static) {
        let h = Arc::downgrade(self);
        std::thread::spawn(move || {
            let mut last = SystemTime::now();
            let mut addrs = local_addrs();
            loop {
                std::thread::sleep(tick);
                let Some(hub) = h.upgrade() else { return };
                let now = SystemTime::now();
                let cur = local_addrs();
                let woke = slept(last, now, tick);
                let moved = cur != addrs;
                last = now;
                addrs = cur;
                if woke || moved {
                    on_wake(&hub);
                }
            }
        });
    }

    /// Go `Hub.reconnectAll`: reconnects/pings every configured host.
    pub fn reconnect_all(&self) {
        let hosts = self.hosts();
        for c in self.settings().hosts {
            let Some(hh) = hosts.host_for(&c.name) else { continue };
            std::thread::spawn(move || {
                if let Some(hd) = hh.as_hostd() {
                    if hh.state() != crate::traits::HostState::Connected {
                        hh.reconnect();
                        return;
                    }
                    let ctx = sb_hosts::Ctx::background().with_timeout(Duration::from_secs(5));
                    if hh.info(&ctx).is_err() {
                        hd.refresh();
                    }
                } else {
                    hh.reconnect();
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sleep_is_measured_on_the_wall_clock() {
        let before = SystemTime::now();
        let after = before + Duration::from_secs(5) + Duration::from_secs(600);
        assert!(slept(before, after, Duration::from_secs(5)), "a ten minute gap on the wall clock was not a sleep");
        assert!(!slept(before, before + Duration::from_secs(5), Duration::from_secs(5)), "one tick read as a sleep");
    }

    #[test]
    fn local_addrs_skip_loopback() {
        for a in local_addrs() {
            assert!(!a.starts_with("127.") && !a.starts_with("::1/"), "{a}");
        }
    }
}
