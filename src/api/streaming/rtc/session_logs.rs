//! RTC threads may finish out of order. Serialize transfer of ownership with
//! both setup and teardown, never with a network wait or steady-state media.
use std::sync::{Mutex, MutexGuard};

static CURRENT: Mutex<u64> = Mutex::new(0);

#[derive(Clone, Copy)]
pub(crate) struct Owner(u64);

fn current() -> MutexGuard<'static, u64> {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner())
}

impl Owner {
    pub(crate) fn claim() -> Self {
        let mut id = current();
        *id = id.wrapping_add(1);
        Self(*id)
    }

    pub(crate) fn enter(self) -> Option<impl Drop> {
        let id = current();
        (*id == self.0).then_some(id)
    }

    pub(crate) fn finish(self, flush: impl FnOnce()) {
        let mut id = current();
        if *id == self.0 {
            *id = id.wrapping_add(1);
            flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delayed_thread_cannot_close_or_initialize_the_next_session() {
        for _ in 0..100 {
            let a = Owner::claim();
            let b = Owner::claim();
            std::thread::spawn(move || {
                assert!(a.enter().is_none());
                a.finish(|| panic!("stale flush"));
            }).join().unwrap();
            assert!(b.enter().is_some());
            let mut count = 0;
            b.finish(|| count += 1);
            b.finish(|| count += 1);
            assert_eq!(count, 1);
            assert!(b.enter().is_none());
        }
    }
}
