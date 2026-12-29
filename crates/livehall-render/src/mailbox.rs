//! Lock-free hand-over of heap objects between one producer thread and one
//! real-time consumer thread.
//!
//! * `post` (producer): publish the newest object; an unconsumed older one is
//!   freed by the producer.
//! * `take` (consumer): take the newest object, if any. Never blocks, never
//!   allocates or frees.
//! * `retire` (consumer): hand an object back for freeing; fails (returning
//!   the object) if the single return slot is still occupied.
//! * `collect` (producer): free whatever was handed back.
//!
//! Ownership moves through `AtomicPtr::swap`, so every pointer is owned by
//! exactly one side at any time.

use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};

pub struct Mailbox<T: Send> {
    newest: AtomicPtr<T>,
    returned: AtomicPtr<T>,
}

// SAFETY: the mailbox only moves `Box<T>` ownership between threads through
// atomic swaps; `T: Send` makes that sound.
unsafe impl<T: Send> Send for Mailbox<T> {}
unsafe impl<T: Send> Sync for Mailbox<T> {}

impl<T: Send> Default for Mailbox<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Send> Mailbox<T> {
    pub fn new() -> Self {
        Mailbox {
            newest: AtomicPtr::new(ptr::null_mut()),
            returned: AtomicPtr::new(ptr::null_mut()),
        }
    }

    /// Producer: publish `v`, dropping a previously posted value that was
    /// never taken.
    pub fn post(&self, v: Box<T>) {
        let old = self.newest.swap(Box::into_raw(v), Ordering::AcqRel);
        if !old.is_null() {
            // SAFETY: `old` came from `Box::into_raw` and the swap made us its
            // only owner.
            drop(unsafe { Box::from_raw(old) });
        }
    }

    /// Consumer: take the newest value.
    pub fn take(&self) -> Option<Box<T>> {
        let p = self.newest.swap(ptr::null_mut(), Ordering::AcqRel);
        if p.is_null() {
            None
        } else {
            // SAFETY: as above; the swap transferred ownership to us.
            Some(unsafe { Box::from_raw(p) })
        }
    }

    /// True if a posted value is waiting.
    pub fn has_new(&self) -> bool {
        !self.newest.load(Ordering::Acquire).is_null()
    }

    /// Consumer: hand `v` back to be freed by the producer.
    pub fn retire(&self, v: Box<T>) -> Result<(), Box<T>> {
        let raw = Box::into_raw(v);
        match self.returned.compare_exchange(
            ptr::null_mut(),
            raw,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => Ok(()),
            // SAFETY: the exchange failed, so `raw` is still exclusively ours.
            Err(_) => Err(unsafe { Box::from_raw(raw) }),
        }
    }

    /// Producer: free a value handed back by the consumer.
    pub fn collect(&self) {
        let p = self.returned.swap(ptr::null_mut(), Ordering::AcqRel);
        if !p.is_null() {
            // SAFETY: ownership transferred by the swap.
            drop(unsafe { Box::from_raw(p) });
        }
    }
}

impl<T: Send> Drop for Mailbox<T> {
    fn drop(&mut self) {
        for slot in [&self.newest, &self.returned] {
            let p = slot.swap(ptr::null_mut(), Ordering::AcqRel);
            if !p.is_null() {
                // SAFETY: we have `&mut self`; nobody else can hold the pointer.
                drop(unsafe { Box::from_raw(p) });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;

    struct Counted(Arc<AtomicUsize>, u64);
    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn every_object_is_freed_exactly_once_under_contention() {
        let drops = Arc::new(AtomicUsize::new(0));
        let mb = Arc::new(Mailbox::<Counted>::new());
        let n = 20_000u64;
        let producer = {
            let mb = mb.clone();
            let drops = drops.clone();
            std::thread::spawn(move || {
                for i in 0..n {
                    mb.post(Box::new(Counted(drops.clone(), i)));
                    mb.collect();
                }
            })
        };
        let mut held: Option<Box<Counted>> = None;
        let mut last_seen = 0;
        while !producer.is_finished() || mb.has_new() {
            if let Some(v) = mb.take() {
                assert!(v.1 >= last_seen, "values arrive in order");
                last_seen = v.1;
                if let Some(old) = held.replace(v) {
                    if let Err(back) = mb.retire(old) {
                        drop(back);
                    }
                }
            }
        }
        producer.join().unwrap();
        drop(held);
        mb.collect();
        drop(Arc::try_unwrap(mb).ok().unwrap());
        assert_eq!(drops.load(Ordering::SeqCst), n as usize);
    }
}
