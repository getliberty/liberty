//! Random tenants for the isolation property: two organizations, each with
//! projects that hold datasets, CORS origins, GraphQL APIs and webhooks, the
//! grants of a principal of the first one, and what those grants should
//! show (the visibility rules, restated as the oracle).

use liberty_core::{
    AclMode, CorsOriginId, DatasetName, DatasetScope, GraphqlTag, OrganizationId, ProjectId,
    WebhookId,
};
use liberty_store::{
    ManageCatalog, NewDataset, OrganizationGrant, OrganizationStanding, ProjectDraft, ScopeGrants,
    ScopeIssuer, Store, TenantScope,
};
use proptest::prelude::*;
use proptest::sample::subsequence;
use serde_json::value::RawValue;
use sqlx::{PgConnection, PgPool};

const DATASETS: [&str; 3] = ["production", "staging", "d3"];

/// The shape of one project.
#[derive(Debug, Clone)]
pub(crate) struct ProjectSpec {
    datasets: Vec<&'static str>,
    origins: usize,
    apis: usize,
    hooks: usize,
}

/// Which grant the principal of organization A holds.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Grant {
    /// Administers A: A and every project of A.
    Administrator,
    /// A plain member of A: A, no project.
    Member,
    /// One project of A (the index, modulo A's projects): that project,
    /// and A by id and name.
    Project(usize),
}

/// The shape of one case.
#[derive(Debug, Clone)]
pub(crate) struct WorldSpec {
    a: Vec<ProjectSpec>,
    b: Vec<ProjectSpec>,
    grant: Grant,
}

fn project_spec() -> impl Strategy<Value = ProjectSpec> {
    (
        subsequence(DATASETS.as_slice(), 1..=3),
        1..=2usize,
        1..=2usize,
        1..=2usize,
    )
        .prop_map(|(datasets, origins, apis, hooks)| ProjectSpec {
            datasets,
            origins,
            apis,
            hooks,
        })
}

pub(crate) fn world_spec() -> impl Strategy<Value = WorldSpec> {
    let grant = prop_oneof![
        Just(Grant::Administrator),
        Just(Grant::Member),
        (0..3usize).prop_map(Grant::Project)
    ];
    (
        proptest::collection::vec(project_spec(), 1..=3),
        proptest::collection::vec(project_spec(), 1..=3),
        grant,
    )
        .prop_map(|(a, b, grant)| WorldSpec { a, b, grant })
}

/// One stored project and the ids of what it holds.
#[derive(Debug, Clone)]
pub(crate) struct Project {
    pub(crate) organization: OrganizationId,
    pub(crate) id: ProjectId,
    pub(crate) datasets: Vec<DatasetName>,
    pub(crate) origins: Vec<CorsOriginId>,
    pub(crate) apis: Vec<(DatasetName, GraphqlTag)>,
    pub(crate) hooks: Vec<WebhookId>,
}

impl Project {
    /// `project.<its first dataset>`.
    pub(crate) fn dataset(&self) -> DatasetScope {
        DatasetScope {
            project: self.id.clone(),
            dataset: self.datasets[0].clone(),
        }
    }
}

/// A stored case: every project of both organizations, A's grants, and
/// what they should show.
#[derive(Debug)]
pub(crate) struct World {
    pub(crate) projects: Vec<Project>,
    pub(crate) grants: ScopeGrants,
    /// The organizations A's principal should see as a member or more (A,
    /// unless it holds only a project of A).
    pub(crate) member_organizations: Vec<OrganizationId>,
    /// The projects it should see.
    pub(crate) visible_projects: Vec<ProjectId>,
}

/// Stores `spec` as case `case` (ids are unique per case, so cases share a
/// database and every earlier case's rows are foreign too).
pub(crate) async fn build(
    store: &Store,
    issuer: &ScopeIssuer,
    case: usize,
    spec: &WorldSpec,
) -> World {
    let organizations =
        [format!("a{case}"), format!("b{case}")].map(|id| id.parse::<OrganizationId>().unwrap());
    let mut tx = store.manage().begin().await.unwrap();
    for organization in &organizations {
        sqlx::query("INSERT INTO organizations (organization_id, name) VALUES ($1, $1)")
            .bind(organization.as_str())
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    let all = ManageCatalog::resolve_scope(issuer, &mut tx, &ScopeGrants::instance())
        .await
        .unwrap();
    let mut projects = Vec::new();
    for (organization, specs) in organizations.iter().zip([&spec.a, &spec.b]) {
        for project in specs {
            projects.push(project_with(issuer, &mut tx, &all, organization, project).await);
        }
    }
    tx.commit().await.unwrap();
    let a = &organizations[0];
    let of_a: Vec<ProjectId> = projects
        .iter()
        .filter(|p| &p.organization == a)
        .map(|p| p.id.clone())
        .collect();
    let in_a = |standing| ScopeGrants {
        instance: false,
        organizations: vec![OrganizationGrant {
            organization: a.clone(),
            standing,
        }],
        projects: Vec::new(),
    };
    let (grants, member_organizations, visible_projects) = match spec.grant {
        Grant::Administrator => (
            in_a(OrganizationStanding::Administrator),
            vec![a.clone()],
            of_a,
        ),
        Grant::Member => (
            in_a(OrganizationStanding::Member),
            vec![a.clone()],
            Vec::new(),
        ),
        Grant::Project(n) => {
            let project = of_a[n % of_a.len()].clone();
            let grants = ScopeGrants {
                instance: false,
                organizations: Vec::new(),
                projects: vec![project.clone()],
            };
            (grants, Vec::new(), vec![project])
        }
    };
    World {
        projects,
        grants,
        member_organizations,
        visible_projects,
    }
}

async fn project_with(
    issuer: &ScopeIssuer,
    tx: &mut PgConnection,
    all: &TenantScope,
    organization: &OrganizationId,
    spec: &ProjectSpec,
) -> Project {
    let id = ManageCatalog::create_project(
        tx,
        all,
        &ProjectDraft {
            organization,
            display_name: "P",
            first_member: None,
            first_cors_origin: None,
        },
    )
    .await
    .unwrap()
    .id;
    // The instance scope of the call above predates the project.
    let all = ManageCatalog::resolve_scope(issuer, tx, &ScopeGrants::instance())
        .await
        .unwrap();
    let datasets: Vec<DatasetName> = spec.datasets.iter().map(|d| d.parse().unwrap()).collect();
    for dataset in &datasets {
        let scope = DatasetScope {
            project: id.clone(),
            dataset: dataset.clone(),
        };
        ManageCatalog::create_dataset(tx, &all, &NewDataset::new(&scope, AclMode::Public, "u1"))
            .await
            .unwrap();
    }
    let mut origins = Vec::new();
    for n in 0..spec.origins {
        let origin = format!("https://o{n}.example.test");
        let row = ManageCatalog::add_cors_origin(tx, &all, &id, &origin, true)
            .await
            .unwrap();
        origins.push(row.id);
    }
    let mut apis = Vec::new();
    let spec_text = RawValue::from_string("{}".to_owned()).unwrap();
    for n in 0..spec.apis {
        let scope = DatasetScope {
            project: id.clone(),
            dataset: datasets[n % datasets.len()].clone(),
        };
        let tag: GraphqlTag = format!("t{n}").parse().unwrap();
        ManageCatalog::deploy_graphql_api(tx, &all, &scope, &tag, "gen3", false, &spec_text)
            .await
            .unwrap();
        apis.push((scope.dataset, tag));
    }
    let mut hooks = Vec::new();
    for n in 0..spec.hooks {
        let hook: WebhookId = format!("{id}h{n}").parse().unwrap();
        sqlx::query(
            "INSERT INTO webhooks (webhook_id, project_id, dataset_name, name, url, http_method,
                                   api_version, rule, created_by)
             VALUES ($1, $2, '*', $1, 'https://hook.example.test', 'POST', 'v1', '{}', 'u1')",
        )
        .bind(hook.as_str())
        .bind(id.as_str())
        .execute(&mut *tx)
        .await
        .unwrap();
        hooks.push(hook);
    }
    Project {
        organization: organization.clone(),
        id,
        datasets,
        origins,
        apis,
        hooks,
    }
}

/// Every management table as text, to compare before and after.
pub(crate) async fn snapshot(pool: &PgPool) -> Vec<String> {
    let mut tables = Vec::new();
    for table in [
        "organizations",
        "projects",
        "datasets",
        "cors_origins",
        "graphql_apis",
        "webhooks",
    ] {
        let sql =
            format!("SELECT coalesce(json_agg(t ORDER BY t::text), '[]')::text FROM {table} t");
        tables.push(
            sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                .fetch_one(pool)
                .await
                .unwrap(),
        );
    }
    tables
}
