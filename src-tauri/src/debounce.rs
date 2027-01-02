use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tokio::sync::{Mutex, MutexGuard};

/// Collapses a burst of requests into its last one, and runs one at a time.
pub(crate) struct Debouncer {
    latest: AtomicU64,
    running: Mutex<()>,
}

impl Debouncer {
    pub(crate) const fn new() -> Self {
        Self {
            latest: AtomicU64::new(0),
            running: Mutex::const_new(()),
        }
    }

    /// Registers a request, superseding every earlier one that hasn't started.
    pub(crate) fn request(&self) -> u64 {
        self.latest.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Waits for `quiet` to pass without a newer request. Returns `None` if one
    /// arrived; otherwise the caller does its work while holding the guard.
    pub(crate) async fn settle(&self, request: u64, quiet: Duration) -> Option<MutexGuard<'_, ()>> {
        tokio::time::sleep(quiet).await;
        if !self.is_latest(request) {
            return None;
        }
        let guard = self.running.lock().await;
        // A newer request may have arrived while earlier work was finishing.
        self.is_latest(request).then_some(guard)
    }

    fn is_latest(&self, request: u64) -> bool {
        self.latest.load(Ordering::SeqCst) == request
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUIET: Duration = Duration::from_millis(5);

    #[test]
    fn only_the_last_request_in_a_burst_runs() {
        tauri::async_runtime::block_on(async {
            let debouncer = Debouncer::new();
            let (first, second, last) = (
                debouncer.request(),
                debouncer.request(),
                debouncer.request(),
            );
            assert!(debouncer.settle(first, QUIET).await.is_none());
            assert!(debouncer.settle(second, QUIET).await.is_none());
            assert!(debouncer.settle(last, QUIET).await.is_some());
        });
    }

    #[test]
    fn spaced_out_requests_all_run() {
        tauri::async_runtime::block_on(async {
            let debouncer = Debouncer::new();
            for _ in 0..2 {
                let request = debouncer.request();
                assert!(debouncer.settle(request, QUIET).await.is_some());
            }
        });
    }
}
