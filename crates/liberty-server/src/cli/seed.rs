//! `liberty seed`: creates a project and a dataset when missing and
//! imports an NDJSON file into it through the chunked bulk importer
//! (`Store::import_job`, `Store::import_next_chunk`, `Store::finish_import_job`).
//!
//! Idempotent: the project and dataset are only created when absent, and
//! documents are only imported into an empty dataset. `--replace` imports
//! into a non-empty one too; each imported document replaces the one with
//! its `_id` (`createOrReplace`, like `sanity dataset import --replace`), and
//! documents the file does not name stay.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;

use anyhow::Context as _;
use clap::Args;
use liberty_core::{AclMode, DatasetName, DatasetScope, ProjectId, TransactionId};
use liberty_import::TargetAcl;
use liberty_store::{
    DatasetHandle, DocumentBody, ImportJob, ImportMode, NdjsonDocuments, NdjsonError, NewProject,
    PROJECTED_GROUPS_HINT, ResumableSource, SourceOffset, SourcePosition, Store, StoreError,
    read_ndjson,
};

use crate::database::DatabaseConfig;

/// Who the seed command records as the dataset's creator and the import's
/// author.
const SEED_AUTHOR: &str = "liberty-seed";

/// Flags of `liberty seed`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct SeedConfig {
    /// The project (created when missing).
    #[arg(long)]
    pub(crate) project: ProjectId,
    /// The dataset (created when missing).
    #[arg(long)]
    pub(crate) dataset: DatasetName,
    /// Access mode for a new dataset (public by default, private or custom).
    /// Refuse an existing dataset if its mode differs from the one named.
    #[arg(long)]
    pub(crate) acl_mode: Option<AclMode>,
    /// An NDJSON file of documents, one per line.
    #[arg(long)]
    pub(crate) documents: Option<PathBuf>,
    /// Import into a dataset that already holds documents, replacing those
    /// with the same `_id`.
    #[arg(long)]
    pub(crate) replace: bool,
    /// The database.
    #[command(flatten)]
    pub(crate) database: DatabaseConfig,
}

/// What a seed run did with the documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SeedOutcome {
    /// No document file was given.
    NoDocuments,
    /// The dataset already holds documents and `--replace` was not given.
    NotEmpty,
    /// The documents were imported in one or more chunks.
    Imported {
        documents: usize,
        transaction: TransactionId,
        /// `_.groups.*` documents left out: the store projects them from
        /// the roles (`liberty role`, `liberty member`).
        projected: usize,
    },
}

/// Runs `liberty seed`.
pub(crate) async fn run(config: SeedConfig) -> anyhow::Result<()> {
    let store = config.database.connect().await?;
    let documents = match &config.documents {
        Some(path) => {
            let file =
                File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
            Some(BufReader::new(file))
        }
        None => None,
    };
    let scope = config.scope();
    match seed(&store, &config, documents).await? {
        SeedOutcome::NoDocuments => tracing::info!(%scope, "project and dataset exist"),
        SeedOutcome::NotEmpty => tracing::info!(
            %scope,
            "the dataset already holds documents; nothing imported (pass --replace to import anyway)"
        ),
        SeedOutcome::Imported {
            documents,
            transaction,
            projected,
        } => {
            tracing::info!(%scope, documents, %transaction, "documents imported");
            if projected > 0 {
                tracing::warn!(
                    %scope,
                    projected,
                    "system.group documents (_.groups.*) not imported: {PROJECTED_GROUPS_HINT}"
                );
            }
        }
    }
    Ok(())
}

impl SeedConfig {
    fn scope(&self) -> DatasetScope {
        DatasetScope {
            project: self.project.clone(),
            dataset: self.dataset.clone(),
        }
    }
}

/// Ensures the project and dataset, then imports `documents` (NDJSON)
/// unless the dataset holds documents and `config.replace` is off.
pub(crate) async fn seed<R: BufRead + Send + 'static>(
    store: &Store,
    config: &SeedConfig,
    documents: Option<R>,
) -> anyhow::Result<SeedOutcome> {
    store
        .ensure_migrated()
        .await
        .context("the database schema is not current; run `liberty migrate`")?;
    let ds = ensure_dataset(store, config).await?;
    let Some(documents) = documents else {
        return Ok(SeedOutcome::NoDocuments);
    };
    let empty = store
        .is_empty(&ds)
        .await
        .context("cannot read the dataset")?;
    if !empty && !config.replace {
        return Ok(SeedOutcome::NotEmpty);
    }
    let mode = if config.replace {
        ImportMode::CreateOrReplace
    } else {
        ImportMode::Create
    };
    import_ndjson(store, &ds, mode, documents).await
}

/// A single pre-read first document chained ahead of the rest of its NDJSON
/// stream so `import_ndjson` can refuse an empty file before opening an
/// `import_jobs` row.
struct PeekedNdjson<R> {
    first: Option<DocumentBody>,
    rest: NdjsonDocuments<R>,
}

impl<R: BufRead> Iterator for PeekedNdjson<R> {
    type Item = Result<DocumentBody, NdjsonError>;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(doc) = self.first.take() {
            return Some(Ok(doc));
        }
        self.rest.next()
    }
}

impl<R> ResumableSource for PeekedNdjson<R> {
    fn offset(&self) -> SourceOffset {
        self.rest.offset()
    }

    fn position(&self) -> SourcePosition {
        self.rest.position()
    }
}

/// Streams `documents` into `ds` in bounded chunks through a resumable import
/// job, finishing the job once exhausted. Peeks the first document first so an
/// empty input fails without creating an unfinished `import_jobs` row.
async fn import_ndjson<R: BufRead + Send + 'static>(
    store: &Store,
    ds: &DatasetHandle,
    mode: ImportMode,
    documents: R,
) -> anyhow::Result<SeedOutcome> {
    let mut rest = read_ndjson(documents);
    let Some(first) = rest.next() else {
        return Err(no_documents()).with_context(|| format!("importing into {}", ds.scope));
    };
    let first = first.with_context(|| format!("importing into {}", ds.scope))?;
    let mut job = store
        .import_job(ds, mode, None)
        .await
        .with_context(|| format!("starting import job for {}", ds.scope))?;
    let source = PeekedNdjson {
        first: Some(first),
        rest,
    };
    let written = write_chunks(store, &mut job, source).await?;
    store
        .finish_import_job(&job)
        .await
        .with_context(|| format!("finishing import job {} for {}", job.id, ds.scope))?;
    let Some(transaction) = written.transaction else {
        return Err(no_documents()).with_context(|| format!("importing into {}", ds.scope));
    };
    Ok(SeedOutcome::Imported {
        documents: written.documents,
        transaction,
        projected: written.projected,
    })
}

/// What the chunks of one seed run wrote and left out.
#[derive(Default)]
struct Written {
    documents: usize,
    transaction: Option<TransactionId>,
    projected: usize,
}

/// The refusal of an input without documents (an empty file, or one whose
/// documents were all left out).
fn no_documents() -> StoreError {
    StoreError::InvalidDocument {
        id: "(none)".to_owned(),
        reason: "an import needs at least one document".to_owned(),
    }
}

/// Commits chunks of `source` through `job` until it is exhausted.
async fn write_chunks<R: BufRead + Send + 'static>(
    store: &Store,
    job: &mut ImportJob,
    source: PeekedNdjson<R>,
) -> anyhow::Result<Written> {
    let mut written = Written::default();
    let scope = job.dataset().scope.clone();
    store
        .import_all(job, source, SEED_AUTHOR, |chunk| {
            written.documents += chunk.written;
            written.projected += chunk.projected.len();
            if let Some(txn) = chunk.transaction {
                written.transaction = Some(txn);
            }
        })
        .await
        .with_context(|| format!("importing into {scope}"))?;
    Ok(written)
}

/// The dataset `config` names, created (with its project) when missing.
async fn ensure_dataset(store: &Store, config: &SeedConfig) -> anyhow::Result<DatasetHandle> {
    let scope = config.scope();
    let catalog = store.catalog();
    match catalog.project(&scope.project).await {
        Ok(_) => {}
        Err(StoreError::ProjectNotFound) => catalog
            .upsert_project(&NewProject::in_default_organization(
                scope.project.clone(),
                scope.project.to_string(),
            ))
            .await
            .with_context(|| format!("cannot create project {}", scope.project))?,
        Err(error) => return Err(error).context("cannot read the project"),
    }
    let (ds, _origin) = catalog
        .ensure_dataset(
            &scope,
            config.acl_mode.unwrap_or(AclMode::Public),
            SEED_AUTHOR,
        )
        .await
        .with_context(|| format!("cannot create dataset {scope}"))?;
    TargetAcl::from(config.acl_mode).check(&ds)?;
    Ok(ds)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use clap::Parser;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

    use super::*;

    #[derive(Debug, Parser)]
    struct Cli {
        #[command(flatten)]
        config: SeedConfig,
    }

    fn config(args: &[&str]) -> SeedConfig {
        let base = [
            "liberty",
            "--database-url",
            "postgres://unused@127.0.0.1:1/x",
            "--project",
            "proj1",
            "--dataset",
            "ds1",
        ];
        Cli::try_parse_from(base.iter().chain(args)).unwrap().config
    }

    /// The store options of `config(&[])`.
    fn store_options() -> liberty_store::StoreOptions {
        config(&[]).database.store_config().options
    }

    async fn migrated(pool: PgPoolOptions, connect: &PgConnectOptions) -> Store {
        let options = store_options();
        let store = Store::from_pool(pool.connect_lazy_with(connect.clone()), options).unwrap();
        store.migrate().await.unwrap();
        store
    }

    fn ndjson(text: &str) -> Cursor<Vec<u8>> {
        Cursor::new(text.as_bytes().to_vec())
    }

    const FIRST: &str =
        "{\"_id\":\"a\",\"_type\":\"t\",\"v\":1}\n{\"_id\":\"drafts.a\",\"_type\":\"t\"}\n";
    const SECOND: &str = "{\"_id\":\"a\",\"_type\":\"t\",\"v\":2}\n";

    async fn body(store: &Store, config: &SeedConfig, id: &str) -> Option<String> {
        let ds = store.dataset(&config.scope()).await.unwrap();
        let request = liberty_store::FetchRequest {
            ids: vec![liberty_store::RequestedId::Document(id.parse().unwrap())],
            include_all_versions: false,
        };
        let fetched = store
            .fetch_in(&ds.scope, &request, |_| liberty_store::ReadAccess::All)
            .await
            .unwrap();
        fetched.into_iter().find_map(|f| match f {
            liberty_store::Fetched::Found { body, .. } => Some(body.as_json().to_owned()),
            liberty_store::Fetched::Omitted { .. } => None,
        })
    }

    #[sqlx::test(migrations = false)]
    async fn seed_is_idempotent(pool: PgPoolOptions, connect: PgConnectOptions) {
        let store = migrated(pool, &connect).await;
        let config = config(&[]);
        let first = seed(&store, &config, Some(ndjson(FIRST))).await.unwrap();
        assert!(
            matches!(first, SeedOutcome::Imported { documents: 2, .. }),
            "{first:?}"
        );
        let before = body(&store, &config, "a").await.unwrap();
        // Again with other documents: project, dataset and documents stay.
        assert_eq!(
            seed(&store, &config, Some(ndjson(SECOND))).await.unwrap(),
            SeedOutcome::NotEmpty
        );
        assert_eq!(
            seed(&store, &config, None::<Cursor<Vec<u8>>>)
                .await
                .unwrap(),
            SeedOutcome::NoDocuments
        );
        assert_eq!(body(&store, &config, "a").await.unwrap(), before);
        let datasets = store.catalog().datasets(&config.project).await.unwrap();
        assert_eq!(datasets.len(), 1);
        assert_eq!(datasets[0].acl_mode, AclMode::Public);
    }

    #[sqlx::test(migrations = false)]
    async fn seed_refuses_an_explicit_acl_mismatch_before_writing(
        pool: PgPoolOptions,
        connect: PgConnectOptions,
    ) {
        let store = migrated(pool, &connect).await;
        let public = config(&[]);
        ensure_dataset(&store, &public).await.unwrap();
        let private = config(&["--acl-mode", "private", "--replace"]);
        let error = seed(&store, &private, Some(ndjson(FIRST)))
            .await
            .unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<liberty_import::TargetError>(),
                Some(liberty_import::TargetError::AclDiffers {
                    existing: AclMode::Public,
                    requested: AclMode::Private,
                    ..
                })
            ),
            "{error:#}"
        );
        assert_eq!(body(&store, &public, "a").await, None);
        let mut other = config(&["--acl-mode", "private"]);
        other.dataset = "other".parse().unwrap();
        ensure_dataset(&store, &other).await.unwrap();
        other.acl_mode = None;
        assert_eq!(
            ensure_dataset(&store, &other).await.unwrap().acl_mode,
            AclMode::Private
        );
    }

    #[sqlx::test(migrations = false)]
    async fn seed_replace_reimports(pool: PgPoolOptions, connect: PgConnectOptions) {
        let store = migrated(pool, &connect).await;
        seed(&store, &config(&[]), Some(ndjson(FIRST)))
            .await
            .unwrap();
        let replace = config(&["--replace"]);
        let outcome = seed(&store, &replace, Some(ndjson(SECOND))).await.unwrap();
        let SeedOutcome::Imported {
            documents: 1,
            transaction,
            ..
        } = outcome
        else {
            panic!("expected one imported document, got {outcome:?}");
        };
        let a: serde_json::Value =
            serde_json::from_str(&body(&store, &replace, "a").await.unwrap()).unwrap();
        assert_eq!(a["v"], 2);
        assert_eq!(a["_rev"], transaction.to_string());
        // A document the second file does not name is kept.
        assert!(body(&store, &replace, "drafts.a").await.is_some());
    }

    #[sqlx::test(migrations = false)]
    async fn seed_never_writes_projected_group_documents(
        pool: PgPoolOptions,
        connect: PgConnectOptions,
    ) {
        let store = migrated(pool, &connect).await;
        let config = config(&[]);
        let input = "{\"_id\":\"a\",\"_type\":\"t\"}\n\
                     {\"_id\":\"_.groups.editors\",\"_type\":\"system.group\"}\n";
        let outcome = seed(&store, &config, Some(ndjson(input))).await.unwrap();
        assert!(
            matches!(
                outcome,
                SeedOutcome::Imported {
                    documents: 1,
                    projected: 1,
                    ..
                }
            ),
            "{outcome:?}"
        );
        let mut conn = <sqlx::PgConnection as sqlx::Connection>::connect_with(&connect)
            .await
            .unwrap();
        let stored: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.documents WHERE id = '_.groups.editors'",
        )
        .fetch_one(&mut conn)
        .await
        .unwrap();
        assert_eq!(stored, 0, "the projection is the only _.groups.* document");
    }

    #[sqlx::test(migrations = false)]
    async fn seed_refuses_an_unmigrated_database(pool: PgPoolOptions, connect: PgConnectOptions) {
        let options = store_options();
        let store = Store::from_pool(pool.connect_lazy_with(connect), options).unwrap();
        let error = seed(&store, &config(&[]), Some(ndjson(FIRST)))
            .await
            .err()
            .unwrap();
        assert!(
            format!("{error:#}").contains("run `liberty migrate`"),
            "{error:#}"
        );
    }

    #[sqlx::test(migrations = false)]
    async fn seed_empty_input_leaves_no_import_job_row(
        pool: PgPoolOptions,
        connect: PgConnectOptions,
    ) {
        let store = migrated(pool, &connect).await;
        let error = seed(&store, &config(&[]), Some(ndjson("\n  \n")))
            .await
            .err()
            .unwrap();
        assert!(
            format!("{error:#}").contains("at least one document"),
            "{error:#}"
        );
        let mut conn = <sqlx::PgConnection as sqlx::Connection>::connect_with(&connect)
            .await
            .unwrap();
        let jobs: i64 = sqlx::query_scalar("SELECT count(*) FROM public.import_jobs")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert_eq!(jobs, 0, "empty input must not leave an unfinished job row");
    }
}
