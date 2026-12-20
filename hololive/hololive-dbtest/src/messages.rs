use std::path::Path;

use hololive_db::postgres::Pool;
use hololive_store::template::{self, Renderer};
use templates::Contract;
use templates_sqlite::{Operation, SnapshotPublisher, SqliteStore};

pub async fn renderer(pool: &Pool) -> Renderer {
    let dir = tempfile::tempdir().unwrap();
    let store = install(pool, &dir.path().join("private/templates.db")).await;
    let renderer = Renderer::new(store.snapshot());
    store.close().await.unwrap();
    renderer
}

pub async fn publish(pool: &Pool, directory: &Path) {
    let dir = tempfile::tempdir().unwrap();
    let store = install(pool, &dir.path().join("private/templates.db")).await;
    let publisher = SnapshotPublisher::open(directory).await.unwrap();
    store.attach_publisher(publisher).await.unwrap();
    store.close().await.unwrap();
}

pub async fn install(pool: &Pool, path: &Path) -> SqliteStore {
    let bundle = template::import(pool).await.unwrap();
    let contract = template::contract().unwrap();
    create(path, contract, bundle).await
}

pub async fn incomplete(pool: &Pool) -> Renderer {
    let dir = tempfile::tempdir().unwrap();
    let bundle = template::import(pool).await.unwrap();
    let contract = template::contract().unwrap();
    let specs = contract
        .specs()
        .filter(|spec| bundle.entries.iter().any(|entry| entry.key == spec.key));
    let partial = Contract::new(&bundle.contract_id, specs.cloned())
        .unwrap()
        .with_jinja_filters(template::register_filters);
    let store = create(&dir.path().join("private/templates.db"), partial, bundle).await;
    let renderer = Renderer::new(store.snapshot());
    store.close().await.unwrap();
    renderer
}

async fn create(path: &Path, contract: Contract, bundle: templates::Bundle) -> SqliteStore {
    SqliteStore::create(
        path,
        contract,
        bundle,
        Operation {
            id: "test-init".into(),
            expected_generation: 0,
            actor: "fixture".into(),
            reason: "install test templates".into(),
        },
    )
    .await
    .unwrap()
}
