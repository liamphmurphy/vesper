//! Shared worker shutdown and usage accounting helpers.
use futures_util::future::BoxFuture;

/// Stops a turn's background worker. Some stops
/// wait for their worker, so stopping is async.
pub struct StopFn(Option<Box<dyn FnOnce() -> BoxFuture<'static, ()> + Send>>);

impl StopFn {
    pub fn new(f: impl FnOnce() -> BoxFuture<'static, ()> + Send + 'static) -> StopFn {
        StopFn(Some(Box::new(f)))
    }

    /// A worker that never started.
    pub fn noop() -> StopFn {
        StopFn(None)
    }

    pub async fn stop(self) {
        if let Some(f) = self.0 {
            f().await;
        }
    }
}

/// Converts dollars to micro-dollars, truncating.
pub(crate) fn usd_micros(usd: f64) -> i64 {
    (usd * 1e6) as i64
}
