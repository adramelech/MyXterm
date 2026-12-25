//! The mock S3 server of `crates/s3/tests`, for tests in other crates: the desktop app has another `sha2` than the mock
//! needs, so it can't include the file itself. A dev-dependency only (127.0.0.1, made-up keys).

#[path = "../../s3/tests/mock/mod.rs"]
mod mock;

pub use mock::*;

/// The server on a thread and runtime of its own, until the process ends.
pub fn spawn(opts: Opts) -> Mock {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        rt.block_on(async move {
            let _ = tx.send(Mock::start(opts).await);
            std::future::pending::<()>().await;
        });
    });
    rx.recv().expect("the mock started")
}
