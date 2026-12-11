//! The bridge to `ripcord-client`, which runs on tokio: a runtime whose worker
//! threads do all network work, and GPUI tasks that await its results.

use std::future::Future;

use gpui::{App, Global};

struct Tokio(tokio::runtime::Runtime);

impl Global for Tokio {}

pub fn init(cx: &mut App) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("ripcord-net")
        .enable_all()
        .build()
        .expect("starting the tokio runtime");
    cx.set_global(Tokio(runtime));
}

/// Runs `future` on the tokio runtime and returns a future that GPUI tasks
/// can await for its output.
pub fn spawn<T: Send + 'static, F: Future<Output = T> + Send + 'static>(
    cx: &App,
    future: F,
) -> impl Future<Output = T> + use<T, F> {
    let handle = cx.global::<Tokio>().0.spawn(future);
    async move { handle.await.expect("a network task panicked") }
}
