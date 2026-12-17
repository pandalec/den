use crate::server::*;
use crate::testutil::*;

/// The stop signal is the whole shutdown: the accept loop ends, `serve`
/// returns, and the sockets this run bound go with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_signal_ends_the_accept_loop_and_takes_its_sockets() {
    let dir = crate::testutil::unique_dir("stop");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("den.sock");
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let server = tokio::spawn(serve(path.clone(), daemon.clone()));
    drop(crate::testutil::connect(&path).await);
    assert!(path.exists(), "the loop is serving");

    daemon.shutdown.stop();
    let finished = tokio::time::timeout(Duration::from_secs(5), server).await;
    assert!(
        finished.is_ok(),
        "the accept loop must end on a stop signal"
    );
    assert!(!path.exists(), "the socket of this run must not outlive it");
}

/// The tasks `serve` starts stop too, rather than being dropped mid-work.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_signal_ends_the_restore_task() {
    let daemon = test_daemon(vec![], Box::new(|_| {})).await;
    let restore = spawn_window_open_restore(daemon.clone());
    daemon.shutdown.stop();
    let finished = tokio::time::timeout(Duration::from_secs(5), restore).await;
    assert!(
        finished.is_ok(),
        "the restore task must end on a stop signal"
    );
}
