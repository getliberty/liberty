//! The object kinds the dump does not print. One present in the schema is an
//! error naming it, never a silent gap: a snapshot that omits a kind cannot
//! say "SQL agrees with Rust", nor that an upgraded database equals a fresh
//! one.

use sqlx::PgConnection;

/// One row per unsupported object: `<kind>: <name>`. Empty when the dump
/// covers the schema.
pub(crate) async fn unsupported(conn: &mut PgConnection) -> Vec<String> {
    let rows: Vec<(String,)> = sqlx::query_as(concat!(
        "SELECT kind || ': ' || name FROM (",
        // User types: enums, domains, ranges, composites, base types.
        "SELECT 'type' AS kind, format('%I.%I', n.nspname, t.typname) AS name \
         FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace \
         LEFT JOIN pg_class c ON c.oid = t.typrelid \
         WHERE ",
        user_schema!(),
        " AND t.typcategory <> 'A' \
         AND (t.typtype IN ('e', 'd', 'r', 'm', 'b') OR (t.typtype = 'c' AND c.relkind = 'c')) \
         UNION ALL ",
        // Relations the dump has no statement for, and relations with grants,
        // row security or rules.
        "SELECT CASE WHEN c.relkind IN ('m', 'f', 'c') THEN 'relation of kind ' || c.relkind::text \
                     WHEN c.relacl IS NOT NULL THEN 'table or sequence ACL' \
                     WHEN c.relrowsecurity OR c.relforcerowsecurity THEN 'row level security' \
                     ELSE 'relation' END, format('%I.%I', n.nspname, c.relname) \
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE ",
        user_schema!(),
        " AND c.relname <> ",
        migration_table_literal!(),
        " \
         AND (c.relkind IN ('m', 'f', 'c') OR c.relacl IS NOT NULL \
              OR c.relrowsecurity OR c.relforcerowsecurity) \
         UNION ALL ",
        "SELECT 'column ACL', format('%I.%I.%I', n.nspname, c.relname, a.attname) \
         FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE ",
        user_schema!(),
        " AND a.attacl IS NOT NULL \
         UNION ALL ",
        "SELECT 'policy', format('%I.%I', n.nspname, p.polname) \
         FROM pg_policy p JOIN pg_class c ON c.oid = p.polrelid \
         JOIN pg_namespace n ON n.oid = c.relnamespace WHERE ",
        user_schema!(),
        " \
         UNION ALL ",
        "SELECT CASE p.prokind WHEN 'a' THEN 'aggregate' ELSE 'window function' END, \
                format('%I.%I', n.nspname, p.proname) \
         FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
         WHERE ",
        user_schema!(),
        " AND p.prokind IN ('a', 'w') \
         UNION ALL ",
        "SELECT 'rule', format('%I.%I', n.nspname, r.rulename) \
         FROM pg_rewrite r JOIN pg_class c ON c.oid = r.ev_class \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE ",
        user_schema!(),
        " AND c.relkind <> 'v' \
         UNION ALL ",
        "SELECT 'comment', format('%s %s', d.classoid::regclass, d.objoid) \
         FROM pg_description d WHERE d.objoid >= 16384 \
         AND d.classoid IN ('pg_class'::regclass, 'pg_proc'::regclass, \
                            'pg_namespace'::regclass, 'pg_type'::regclass) \
         UNION ALL ",
        "SELECT 'default privileges on kind ' || d.defaclobjtype::text, format('%I', n.nspname) \
         FROM pg_default_acl d JOIN pg_namespace n ON n.oid = d.defaclnamespace \
         WHERE d.defaclobjtype <> 'f' \
         UNION ALL ",
        "SELECT 'event trigger', evtname::text FROM pg_event_trigger \
         UNION ALL SELECT 'publication', pubname::text FROM pg_publication \
         UNION ALL SELECT 'extended statistics', stxname::text FROM pg_statistic_ext \
         UNION ALL SELECT 'foreign server', srvname::text FROM pg_foreign_server",
        ") unsupported ORDER BY kind COLLATE \"C\", name COLLATE \"C\""
    ))
    .fetch_all(conn)
    .await
    .unwrap();
    rows.into_iter().map(|(object,)| object).collect()
}
