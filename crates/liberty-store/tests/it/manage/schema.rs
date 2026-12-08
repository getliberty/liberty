//! The management plane schema (`0020_tenancy.sql`, `0021_webhooks.sql`):
//! it applies on top of the current schema, gives existing projects the
//! default organization, and every migration sits in the block its plan
//! reserved. The audit log's append-only rule is `audit_log`.

use sqlx::migrate::{Migrate as _, Migrator};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection, PgPool};

/// The first migration of the management plane's block.
const TENANCY: i64 = 20;

/// The decision that reserves the migration blocks (its "Migration blocks"
/// table is the one home of the block list).
const BLOCKS_DECISION: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../docs/research/migration.md"
);

/// Every `<version>_<name>.sql` file of `migrations/`, as `(version, file)`.
fn migration_files() -> Vec<(i64, String)> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/migrations");
    let mut files: Vec<(i64, String)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            let version = name.split_once('_').unwrap().0.parse().unwrap();
            (version, name)
        })
        .collect();
    files.sort();
    files
}

/// The `| <block> | <first> | <last> |` rows of the decision's
/// "Migration blocks" table, as inclusive version ranges.
fn reserved_blocks() -> Vec<(String, std::ops::RangeInclusive<i64>)> {
    let text = std::fs::read_to_string(BLOCKS_DECISION).unwrap();
    let table = text
        .split_once("## Migration blocks")
        .unwrap_or_else(|| panic!("{BLOCKS_DECISION} has no `## Migration blocks` section"))
        .1;
    table
        .lines()
        .skip_while(|line| !line.starts_with('|'))
        .take_while(|line| line.starts_with('|'))
        .skip(2)
        .map(|row| {
            let cells: Vec<&str> = row.split('|').map(str::trim).collect();
            let number = |cell: &str| cell.trim_matches('`').parse::<i64>().unwrap();
            (cells[1].to_owned(), number(cells[2])..=number(cells[3]))
        })
        .collect()
}

/// Post-block migrations start at 0100 and number densely (`max(base) + 1`).
const POST_BLOCK_START: i64 = 100;

#[test]
fn migrations_follow_the_block_rule() {
    let blocks = reserved_blocks();
    assert!(
        !blocks.is_empty(),
        "no blocks parsed from {BLOCKS_DECISION}"
    );
    let files = migration_files();
    for pair in files.windows(2) {
        assert_ne!(
            pair[0].0, pair[1].0,
            "two migrations share a number: {pair:?}"
        );
    }
    let (legacy, post_block): (Vec<_>, Vec<_>) = files
        .into_iter()
        .partition(|(version, _)| *version < POST_BLOCK_START);
    for (version, file) in &legacy {
        assert!(
            blocks.iter().any(|(_, range)| range.contains(version)),
            "{file} is in no block of {BLOCKS_DECISION}; new migrations start at {POST_BLOCK_START:04}"
        );
    }
    for (block, range) in &blocks {
        let used: Vec<i64> = legacy
            .iter()
            .map(|(version, _)| *version)
            .filter(|version| range.contains(version))
            .collect();
        let dense: Vec<i64> = (*range.start()..).take(used.len()).collect();
        assert_eq!(
            used, dense,
            "block {block} must be numbered densely from its first number"
        );
    }
    let post_versions: Vec<i64> = post_block.iter().map(|(version, _)| *version).collect();
    let dense_post: Vec<i64> = (POST_BLOCK_START..).take(post_versions.len()).collect();
    assert_eq!(
        post_versions, dense_post,
        "post-block migrations (>= {POST_BLOCK_START:04}) must be numbered densely from {POST_BLOCK_START:04}"
    );
}

/// Applies the migrations below `TENANCY` only: the schema as it was
/// before the management plane.
async fn migrate_before_tenancy(conn: &mut PgConnection) {
    let migrator: Migrator = sqlx::migrate!("./migrations");
    conn.ensure_migrations_table(migrator.table_name.as_ref())
        .await
        .unwrap();
    for migration in migrator.iter().filter(|m| m.version < TENANCY) {
        conn.apply(migrator.table_name.as_ref(), migration)
            .await
            .unwrap();
    }
}

#[sqlx::test(migrations = false)]
async fn existing_projects_get_the_default_organization(
    _pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut conn = PgConnection::connect_with(&connect).await.unwrap();
    migrate_before_tenancy(&mut conn).await;
    sqlx::query("INSERT INTO projects (project_id, display_name) VALUES ('old1', 'Old')")
        .execute(&mut conn)
        .await
        .unwrap();
    sqlx::migrate!("./migrations").run(&mut conn).await.unwrap();
    let (organization, name): (String, String) = sqlx::query_as(
        "SELECT o.organization_id, o.name
         FROM projects p JOIN organizations o USING (organization_id)
         WHERE p.project_id = 'old1'",
    )
    .fetch_one(&mut conn)
    .await
    .unwrap();
    assert_eq!(name, "Default organization");
    let organizations: i64 = sqlx::query_scalar("SELECT count(*) FROM organizations")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(organizations, 1, "one default organization, {organization}");
    conn.close().await.unwrap();
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn mgmt_migrations_apply_on_current_schema(pool: PgPool) {
    for table in [
        "organizations",
        "cors_origins",
        "graphql_apis",
        "audit_events",
        "key_registry",
        "webhooks",
        "webhook_network_allowlist",
    ] {
        let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(format!("public.{table}"))
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(exists, "table {table} missing");
    }
    // A dataset name is unique among live datasets only.
    sqlx::query(
        "INSERT INTO projects (project_id, organization_id, display_name)
         VALUES ('p1', 'default', 'P1')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let insert = "INSERT INTO datasets (project_id, name, acl_mode, created_by, deleted_at)
                  VALUES ('p1', 'd1', 'public', 'u1', $1)";
    let now = Some(time::OffsetDateTime::now_utc());
    sqlx::query(insert).bind(now).execute(&pool).await.unwrap();
    sqlx::query(insert)
        .bind(None::<time::OffsetDateTime>)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        sqlx::query(insert)
            .bind(None::<time::OffsetDateTime>)
            .execute(&pool)
            .await
            .is_err(),
        "two live datasets with one name"
    );
}
