//! Threads and the clock, with stand-ins for WebAssembly.
//!
//! The simulation spreads its work over scoped threads and times its stages.
//! `wasm32-unknown-unknown` (a browser) has neither threads nor a clock in
//! `std`. There, and with the feature `inline-threads` (which lets the same
//! code path be tested natively), [`scope`] runs every job at the place it is
//! spawned and [`Instant`] measures nothing. Every job writes to its own slot
//! and the slots are read in a fixed order, so the result is the same either
//! way.

#[cfg(not(any(target_arch = "wasm32", feature = "inline-threads")))]
pub use std::thread::scope;
#[cfg(not(any(target_arch = "wasm32", feature = "inline-threads")))]
pub use std::time::Instant;

#[cfg(any(target_arch = "wasm32", feature = "inline-threads"))]
pub use inline::{scope, Instant};

#[cfg(any(target_arch = "wasm32", feature = "inline-threads"))]
mod inline {
    use std::marker::PhantomData;
    use std::time::Duration;

    /// Stand-in for `std::thread::Scope`.
    pub struct Scope<'scope, 'env: 'scope> {
        scope: PhantomData<&'scope mut &'scope ()>,
        env: PhantomData<&'env mut &'env ()>,
    }

    /// Stand-in for `std::thread::ScopedJoinHandle`: the job has already run.
    pub struct Handle<T>(T);

    impl<T> Handle<T> {
        pub fn join(self) -> std::thread::Result<T> {
            Ok(self.0)
        }
    }

    impl<'scope, 'env> Scope<'scope, 'env> {
        /// Runs the job now, on the calling thread.
        pub fn spawn<F, T>(&'scope self, f: F) -> Handle<T>
        where
            F: FnOnce() -> T + 'scope,
            T: 'scope,
        {
            Handle(f())
        }
    }

    /// Like `std::thread::scope`, without threads.
    pub fn scope<'env, F, T>(f: F) -> T
    where
        F: for<'scope> FnOnce(&'scope Scope<'scope, 'env>) -> T,
    {
        f(&Scope {
            scope: PhantomData,
            env: PhantomData,
        })
    }

    /// Stand-in for `std::time::Instant`: no time passes.
    #[derive(Clone, Copy, Debug)]
    pub struct Instant;

    impl Instant {
        pub fn now() -> Instant {
            Instant
        }

        pub fn elapsed(&self) -> Duration {
            Duration::ZERO
        }
    }
}
