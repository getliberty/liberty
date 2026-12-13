//! Robots (API tokens) over the Access API on the global host, as `sanity
//! tokens list|create|delete|rotate` call them (API `v2025-07-11`): `GET|POST /access/project/<p>/robots` (`token.list`,
//! paged; `token.create`, 201), `DELETE …/robots/<id>` (`token.delete`,
//! 204), `POST /access/robots/me/rotate` (`token.rotate`, as the robot) and
//! `GET /access/project/<p>/roles` (`role.list`, read by `tokens create
//! --role`). Organization robots are not served: a path naming an
//! organization is 404. The catalog commands decide everything; after a
//! delete or rotate this node's data-plane cache forgets the robot at once
//! (`Authenticator::forget_robot`, which states the bound on other nodes).
//! Human review: auth.

use std::sync::Arc;

use axum::extract::State;
use axum::routing::{MethodRouter, delete, get, post};
use axum::{Extension, Json};
use http::StatusCode;
use http::request::Parts;
use liberty_core::{ProjectId, RobotId};
use liberty_manage::tokens::{self, Create, Delete, List, RoleList, Rotate};
use liberty_wire::manage::robots::{
    AccessQuery, AccessRole, CreateRobotRequest, Membership, PROJECT, Page, Resource, Robot,
    RobotWithToken,
};

use super::resource::ResourcePath;
use crate::error::ApiError;
use crate::extract::from_parts_extractor;
use crate::extract::{ApiVersion, JsonBody, RawQuery, param, validation};
use crate::framework::ManagementCall;
use crate::state::AppState;

pub(super) fn collection_route() -> MethodRouter<Arc<AppState>> {
    get(list).post(create)
}

pub(super) fn item_route() -> MethodRouter<Arc<AppState>> {
    delete(remove)
}

pub(super) fn rotate_route() -> MethodRouter<Arc<AppState>> {
    post(rotate)
}

pub(super) fn roles_route() -> MethodRouter<Arc<AppState>> {
    get(roles)
}

async fn list(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    path: ResourcePath,
    RawQuery(pairs): RawQuery,
) -> Result<Json<Page<Robot>>, ApiError> {
    let project = path.project()?;
    let query = AccessQuery::parse(pairs)?;
    let after = query
        .next_cursor
        .map(|cursor| cursor.parse::<RobotId>())
        .transpose()
        .map_err(|error| validation(format!("invalid nextCursor: {error}")))?;
    let limit = query.limit;
    let robots = call
        .run(List {
            project,
            after,
            limit: Some(limit),
        })
        .await?;
    // A full page may have a successor; the CLI asks until the cursor is
    // null, so the last page is the first short (possibly empty) one.
    let next_cursor = (robots.len() == usize::from(limit.get()))
        .then(|| robots.last().map(|robot| robot.id.to_string()))
        .flatten();
    let data = robots.into_iter().map(wire).collect();
    Ok(Json(Page { data, next_cursor }))
}

async fn create(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    path: ResourcePath,
    RawQuery(pairs): RawQuery,
    JsonBody(request): JsonBody<CreateRobotRequest>,
) -> Result<(StatusCode, Json<RobotWithToken>), ApiError> {
    let project = path.project()?;
    AccessQuery::parse(pairs)?;
    let roles = project_roles(&project, request.memberships)?;
    let command = Create::new(project, request.label, roles, request.expires_at);
    let created = call.run(command).await?;
    Ok((StatusCode::CREATED, Json(with_token(created))))
}

async fn remove(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    Extension(call): Extension<ManagementCall>,
    path: ResourcePath,
    RobotPath(robot): RobotPath,
) -> Result<StatusCode, ApiError> {
    let project = path.project()?;
    call.run(Delete {
        project,
        robot: robot.clone(),
    })
    .await?;
    state.auth().forget_robot(&robot);
    Ok(StatusCode::NO_CONTENT)
}

async fn rotate(
    _: ApiVersion,
    State(state): State<Arc<AppState>>,
    Extension(call): Extension<ManagementCall>,
) -> Result<Json<RobotWithToken>, ApiError> {
    let rotated = call.run(Rotate {}).await?;
    state.auth().forget_robot(&rotated.robot.id);
    Ok(Json(with_token(rotated)))
}

async fn roles(
    _: ApiVersion,
    Extension(call): Extension<ManagementCall>,
    path: ResourcePath,
    RawQuery(pairs): RawQuery,
) -> Result<Json<Page<AccessRole>>, ApiError> {
    let project = path.project()?;
    AccessQuery::parse(pairs)?;
    let roles = call
        .run(RoleList {
            project: project.clone(),
        })
        .await?;
    let data = roles
        .into_iter()
        .map(|role| AccessRole {
            name: role.name.to_owned(),
            title: role.title.to_owned(),
            description: String::new(),
            is_custom: false,
            resource_type: PROJECT.to_owned(),
            resource_id: project.to_string(),
            applies_to_users: true,
            applies_to_robots: role.applies_to_robots,
        })
        .collect();
    // Every built-in fits one page.
    Ok(Json(Page {
        data,
        next_cursor: None,
    }))
}

/// The role names of a project token's one membership, on the URL's
/// project: the only robot Liberty serves.
fn project_roles(
    project: &ProjectId,
    memberships: Vec<liberty_wire::manage::robots::MembershipRequest>,
) -> Result<Vec<String>, ApiError> {
    match <[_; 1]>::try_from(memberships) {
        Ok([membership])
            if membership.resource_type == PROJECT
                && membership.resource_id == project.as_str() =>
        {
            Ok(membership.role_names)
        }
        _ => Err(validation(format!(
            "a project token holds exactly one membership: on project {project}"
        ))),
    }
}

/// A robot as the CLI reads it.
fn wire(robot: tokens::Robot) -> Robot {
    let project = robot.project.to_string();
    Robot {
        id: robot.id.to_string(),
        label: robot.label,
        created_at: robot.created_at,
        memberships: vec![Membership {
            resource_type: PROJECT.to_owned(),
            resource_id: project.clone(),
            role_names: robot.roles,
            last_seen_at: robot.last_used_at,
        }],
        expires_at: robot.expires_at,
        managed_by: Resource {
            resource_type: PROJECT.to_owned(),
            resource_id: project,
        },
    }
}

/// A robot and its token, the one answer that shows it.
fn with_token(created: tokens::RobotWithToken) -> RobotWithToken {
    let token = created.token.expose().to_owned();
    RobotWithToken {
        robot: wire(created.robot),
        token,
    }
}

/// The `{robot}` segment: a robot id.
struct RobotPath(RobotId);

from_parts_extractor!(RobotPath, Self::parse);

impl RobotPath {
    fn parse(parts: &Parts) -> Result<Self, ApiError> {
        param(parts, "robot")?
            .parse()
            .map(Self)
            .map_err(|error| validation(format!("invalid token id: {error}")))
    }
}
