use std::sync::{Arc, Mutex};

use tokio::runtime::{Builder, Runtime};

use super::database_exists;
use crate::TestDatabase;

fn name_after_panic(runtime: Runtime) -> String {
    let slot = Arc::new(Mutex::new(None));
    let captured = Arc::clone(&slot);
    let outcome = std::thread::spawn(move || {
        runtime.block_on(async move {
            let database = TestDatabase::blank().await;
            *captured.lock().expect("slot") = Some(database.name().to_owned());
            assert!(database.name().is_empty(), "dbtest guard probe");
        });
    })
    .join();
    assert!(outcome.is_err(), "the probe must panic");
    let name = slot.lock().expect("slot").clone();
    name.expect("database created before the panic")
}

fn exists_now(name: &str) -> bool {
    Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(database_exists(name))
}

#[test]
fn databases_are_dropped_when_a_current_thread_test_panics() {
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let name = name_after_panic(runtime);
    assert!(!exists_now(&name), "{name} survived the panic");
}

#[test]
fn databases_are_dropped_when_a_multi_thread_test_panics() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let name = name_after_panic(runtime);
    assert!(!exists_now(&name), "{name} survived the panic");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn databases_are_dropped_with_their_guard() {
    let database = TestDatabase::blank().await;
    let name = database.name().to_owned();
    assert!(database_exists(&name).await);
    drop(database);
    assert!(!database_exists(&name).await);
}
