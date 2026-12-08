//! Per-dataset embeddings settings and dataset deletion cascade tests (CS3).

use liberty_core::Limits;
use liberty_core::{AclMode, DatasetScope};
use liberty_store::{
    DatasetPurgeOptions, EmbeddingsInput, ManageCatalog, NewDataset, Store, StoreError,
    StoredEmbeddingsSettings, StoredEmbeddingsStatus,
};
use sqlx::Connection as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::project;
use crate::fixture::{scope, store};
use crate::manage::tenancy::{instance, issuer};

/// Creates `dataset` with `embeddings` through the management statement
/// (the one dataset creation that takes embeddings settings).
async fn create(
    store: &Store,
    dataset: &DatasetScope,
    description: Option<&str>,
    embeddings: EmbeddingsInput<'_>,
) {
    let issuer = issuer(store);
    let mut tx = store.manage().begin().await.unwrap();
    let all = instance(&issuer, &mut tx).await;
    let new = NewDataset {
        description,
        embeddings,
        ..NewDataset::new(dataset, AclMode::Public, "u1")
    };
    ManageCatalog::create_dataset(&mut tx, &all, &new)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn embeddings_settings_lifecycle_and_projection_cap(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let catalog = store.catalog();
    catalog.upsert_project(&project("p1", "One")).await.unwrap();
    let d1 = scope("p1", "d1");
    create(
        &store,
        &d1,
        Some("desc"),
        EmbeddingsInput::Enabled {
            projection: Some("{title}"),
        },
    )
    .await;
    assert_eq!(
        catalog.embeddings_settings(&d1).await.unwrap(),
        StoredEmbeddingsSettings {
            enabled: true,
            projection: Some("{title}".to_owned()),
            status: StoredEmbeddingsStatus::Ready,
        }
    );
    catalog
        .set_embeddings_settings(
            &d1,
            EmbeddingsInput::Enabled {
                projection: Some("myProjection"),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        catalog.embeddings_settings(&d1).await.unwrap(),
        StoredEmbeddingsSettings {
            enabled: true,
            projection: Some("myProjection".to_owned()),
            status: StoredEmbeddingsStatus::Updating,
        }
    );
    catalog
        .set_embeddings_settings(&d1, EmbeddingsInput::Disabled)
        .await
        .unwrap();
    assert_eq!(
        catalog.embeddings_settings(&d1).await.unwrap(),
        StoredEmbeddingsSettings::DISABLED
    );
    let too_big = "x".repeat(Limits::DEFAULT.settings.max_value_bytes + 1);
    assert!(
        catalog
            .set_embeddings_settings(
                &d1,
                EmbeddingsInput::Enabled {
                    projection: Some(&too_big),
                },
            )
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn embeddings_settings_errors_and_delete_cascade(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = store(pool, &connect);
    let catalog = store.catalog();
    catalog.upsert_project(&project("p1", "One")).await.unwrap();
    let d1 = scope("p1", "d1");
    create(
        &store,
        &d1,
        None,
        EmbeddingsInput::Enabled {
            projection: Some("{body}"),
        },
    )
    .await;
    assert!(matches!(
        catalog
            .set_embeddings_settings(&scope("missingproj", "d1"), EmbeddingsInput::Disabled)
            .await,
        Err(StoreError::ProjectNotFound)
    ));
    assert!(matches!(
        catalog
            .set_embeddings_settings(&scope("p1", "missing-ds"), EmbeddingsInput::Disabled)
            .await,
        Err(StoreError::DatasetNotFound(_))
    ));
    catalog.delete_dataset(&d1).await.unwrap();
    assert!(matches!(
        catalog.embeddings_settings(&d1).await,
        Err(StoreError::DatasetNotFound(_))
    ));
    assert!(matches!(
        catalog
            .set_embeddings_settings(&d1, EmbeddingsInput::Disabled)
            .await,
        Err(StoreError::DatasetNotFound(_))
    ));
    assert!(matches!(
        catalog.delete_dataset(&d1).await,
        Err(StoreError::DatasetNotFound(_))
    ));
    let report = store
        .purge_deleted_datasets_once(DatasetPurgeOptions::default())
        .await
        .unwrap();
    assert_eq!(report.datasets_removed, 1);
    let mut conn = sqlx::PgConnection::connect_with(&connect).await.unwrap();
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM public.dataset_embeddings")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(remaining, 0);
}
