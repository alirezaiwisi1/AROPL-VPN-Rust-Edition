//! The one async runtime the transport uses.
//!
//! `h2` and `quinn` are async, while `aropl-core` and the UI are
//! synchronous and must stay so: a TUN read loop cannot be a future. The
//! bridge is here — a small runtime on its own two threads, entered only
//! from inside this crate, and exited again before any value the sync
//! world keeps.

use std::future::Future;
use std::sync::OnceLock;
use tokio::runtime::{Builder, Runtime};
use tokio::task::JoinHandle;

/// The runtime, built once. Two workers: the phone has few cores and the
/// work is one TCP stream and one QUIC socket.
pub fn runtime() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("aropl-transport")
            .enable_all()
            .build()
            .expect("the transport runtime is the only thing it builds")
    })
}

/// Run `f` to completion on the runtime from a synchronous thread.
///
/// shortcut: panics if called from a runtime thread; every caller here is a
/// TUN or UI thread, and the crates above never touch tokio.
pub fn block_on<F: Future>(f: F) -> F::Output {
    runtime().block_on(f)
}

/// Run `f` in the background, detached from the caller's thread.
pub fn spawn<F>(f: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    runtime().spawn(f)
}
