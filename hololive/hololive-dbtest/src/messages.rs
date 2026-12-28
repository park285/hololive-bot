use std::path::Path;

use hololive_store::template::{self, Renderer};
use templates::{Bundle, Contract, Entry};
use templates_sqlite::{Operation, SnapshotPublisher, SqliteStore};

pub async fn renderer() -> Renderer {
    edited(|_| {}).await
}

pub async fn edited(edit: impl FnOnce(&mut Vec<Entry>)) -> Renderer {
    let mut bundle = template::defaults().unwrap();
    edit(&mut bundle.entries);
    let contract = template::contract().unwrap();
    let specs = contract
        .specs()
        .filter(|spec| bundle.entries.iter().any(|entry| entry.key == spec.key));
    let present = Contract::new(&bundle.contract_id, specs.cloned())
        .unwrap()
        .with_jinja_filters(template::register_filters);
    let dir = tempfile::tempdir().unwrap();
    let store = create(&dir.path().join("private/templates.db"), present, bundle).await;
    let renderer = Renderer::new(store.snapshot());
    store.close().await.unwrap();
    renderer
}

pub async fn publish(directory: &Path) {
    let dir = tempfile::tempdir().unwrap();
    let store = install(&dir.path().join("private/templates.db")).await;
    let publisher = SnapshotPublisher::open(directory).await.unwrap();
    store.attach_publisher(publisher).await.unwrap();
    store.close().await.unwrap();
}

pub async fn install(path: &Path) -> SqliteStore {
    let contract = template::contract().unwrap();
    create(path, contract, template::defaults().unwrap()).await
}

async fn create(path: &Path, contract: Contract, bundle: Bundle) -> SqliteStore {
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
