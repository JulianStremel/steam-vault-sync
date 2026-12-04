//! Cooperative cancellation for an operation running on a foreground thread.
use std::cell::RefCell;
use std::io;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);

thread_local! {
    static ACTIVE: RefCell<Option<Cancellation>> = const { RefCell::new(None) };
}

struct Restore(Option<Cancellation>);

impl Drop for Restore {
    fn drop(&mut self) {
        ACTIVE.with(|active| active.replace(self.0.take()));
    }
}

impl Cancellation {
    pub fn request(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Checkpoints observe this token on the calling thread only.
    pub fn scope<T>(&self, operation: impl FnOnce() -> T) -> T {
        let _restore = Restore(ACTIVE.with(|active| active.replace(Some(self.clone()))));
        operation()
    }
}

/// Bind the caller's cancellation token around a scoped worker's work.
pub(crate) fn inherit<T>(work: impl FnOnce() -> T) -> impl FnOnce() -> T {
    let token = ACTIVE.with(|active| active.borrow().clone());
    move || match token {
        Some(token) => token.scope(work),
        None => work(),
    }
}

pub(crate) fn checkpoint() -> io::Result<()> {
    let cancelled = ACTIVE.with(|active| {
        active
            .borrow()
            .as_ref()
            .is_some_and(|token| token.0.load(Ordering::Relaxed))
    });
    if cancelled {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "transfer cancelled",
        ))
    } else {
        Ok(())
    }
}
