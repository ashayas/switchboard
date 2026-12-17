use std::sync::atomic::{AtomicU64, Ordering};
pub(crate) static STEPS: AtomicU64 = AtomicU64::new(0);
pub(crate) static PRESENTED: AtomicU64 = AtomicU64::new(0);
#[derive(Debug, Clone, Copy)]
pub struct FrameStats {
    pub steps: u64,
    pub presented: u64,
}
pub fn stats() -> FrameStats {
    FrameStats {
        steps: STEPS.load(Ordering::Relaxed),
        presented: PRESENTED.load(Ordering::Relaxed),
    }
}
pub fn reset_stats() {
    STEPS.store(0, Ordering::Relaxed);
    PRESENTED.store(0, Ordering::Relaxed);
}
