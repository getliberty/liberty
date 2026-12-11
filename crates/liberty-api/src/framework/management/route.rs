//! Which command an endpoint declares for a request ([`ManagementRoute`]),
//! how its caller is admitted ([`Admission`]), and the binding a request
//! carries to the handler ([`BoundCommand`]): the command its method runs
//! and the project it is held to.

use http::Method;
use liberty_auth::ProjectPermission;
use liberty_core::ProjectId;
use liberty_manage::{ApiFamily, CommandName, Handler, HostRoute, Target};

use crate::error::{ApiError, NotFoundKind};
use crate::framework::AuthNeed;
use crate::host::HostTarget;

/// The endpoint declares its commands, one per method, and how a caller is
/// admitted to run them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ManagementRoute {
    admission: Admission,
    commands: MethodCommands,
}

/// Who may call a management route, and which hosts serve it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Admission {
    /// Liberty's own management routes: the management resolver's bearer
    /// proof; the command's API family names the hosts.
    Bearer,
    /// One of Sanity's routes (`PUT /datasets/<name>`), as clients have
    /// always called it: the data-plane credentials (sessions, project
    /// robots, the dev token) for the request's project, 401 without them
    /// and 403 without this permission (`AuthNeed::ProjectAdmin`); the
    /// endpoint's own host rules.
    Project(ProjectPermission),
}

/// The command of each method; `other` serves the methods without one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct MethodCommands {
    other: Option<RouteCommand>,
    post: Option<RouteCommand>,
    put: Option<RouteCommand>,
    patch: Option<RouteCommand>,
    delete: Option<RouteCommand>,
}

impl MethodCommands {
    /// No command yet.
    pub(crate) const NONE: Self = Self {
        other: None,
        post: None,
        put: None,
        patch: None,
        delete: None,
    };

    /// `GET` (and every method without its own command) runs `C`.
    pub(crate) const fn get<C: Handler>(self) -> Self {
        Self {
            other: Some(RouteCommand::of::<C>()),
            ..self
        }
    }

    /// `POST` runs `C`.
    pub(crate) const fn post<C: Handler>(self) -> Self {
        Self {
            post: Some(RouteCommand::of::<C>()),
            ..self
        }
    }

    /// `PUT` runs `C`.
    pub(crate) const fn put<C: Handler>(self) -> Self {
        Self {
            put: Some(RouteCommand::of::<C>()),
            ..self
        }
    }

    /// `PATCH` runs `C`.
    pub(crate) const fn patch<C: Handler>(self) -> Self {
        Self {
            patch: Some(RouteCommand::of::<C>()),
            ..self
        }
    }

    /// `DELETE` runs `C`.
    pub(crate) const fn delete<C: Handler>(self) -> Self {
        Self {
            delete: Some(RouteCommand::of::<C>()),
            ..self
        }
    }

    fn of(&self, method: &Method) -> Option<RouteCommand> {
        let own = match *method {
            Method::POST => self.post,
            Method::PUT => self.put,
            Method::PATCH => self.patch,
            Method::DELETE => self.delete,
            _ => None,
        };
        own.or(self.other)
    }
}

/// One command and the family whose host serves it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RouteCommand {
    command: CommandName,
    family: Option<ApiFamily>,
}

impl RouteCommand {
    const fn of<C: Handler>() -> Self {
        Self {
            command: C::ENTRY.name(),
            family: C::ENTRY.family(),
        }
    }
}

impl AuthNeed {
    pub(crate) const fn management<C: Handler>() -> Self {
        Self::Management(ManagementRoute {
            admission: Admission::Bearer,
            commands: MethodCommands {
                other: Some(RouteCommand::of::<C>()),
                ..MethodCommands::NONE
            },
        })
    }

    /// A collection path: `GET` runs `L` (list), `POST` runs `C` (create).
    pub(crate) const fn management_collection<L: Handler, C: Handler>() -> Self {
        Self::Management(ManagementRoute {
            admission: Admission::Bearer,
            commands: MethodCommands {
                other: Some(RouteCommand::of::<L>()),
                post: Some(RouteCommand::of::<C>()),
                ..MethodCommands::NONE
            },
        })
    }

    /// Liberty's bearer admission, a command per method (an item path:
    /// read, edit and delete).
    pub(crate) const fn management_methods(commands: MethodCommands) -> Self {
        Self::Management(ManagementRoute {
            admission: Admission::Bearer,
            commands,
        })
    }

    /// A data-plane path whose `commands` methods run a command with
    /// [`Admission::Bearer`] (`POST /projects`), every other method being
    /// [`AuthNeed::Authenticated`] (`GET /projects`).
    pub(crate) const fn authenticated_or_management(commands: MethodCommands) -> Self {
        Self::AuthenticatedOrManagement {
            route: ManagementRoute {
                admission: Admission::Bearer,
                commands,
            },
            after_lookup: false,
        }
    }

    /// A data-plane path whose `commands` methods run a command with
    /// [`Admission::Bearer`] (`PATCH`/`DELETE /projects/{project}`), every
    /// other method being [`AuthNeed::AuthenticatedAfterLookup`] (`GET`).
    pub(crate) const fn authenticated_after_lookup_or_management(commands: MethodCommands) -> Self {
        Self::AuthenticatedOrManagement {
            route: ManagementRoute {
                admission: Admission::Bearer,
                commands,
            },
            after_lookup: true,
        }
    }

    /// One of Sanity's routes ([`Admission::Project`]): each method runs
    /// its command in `commands` through the pipeline.
    pub(crate) const fn project_management(
        permission: ProjectPermission,
        commands: MethodCommands,
    ) -> Self {
        Self::Management(ManagementRoute {
            admission: Admission::Project(permission),
            commands,
        })
    }
}

impl ManagementRoute {
    pub(crate) const fn admission(&self) -> Admission {
        self.admission
    }

    /// Whether `method` runs a command here.
    pub(crate) fn runs(&self, method: &Method) -> bool {
        self.commands.of(method).is_some()
    }

    /// The bearer binding: the method's command on its family's hosts.
    pub(super) fn bind(
        self,
        method: &Method,
        host: Option<&HostTarget>,
    ) -> Result<BoundCommand, ApiError> {
        let route = self
            .commands
            .of(method)
            .ok_or(ApiError::NotFound(NotFoundKind::Route))?;
        let project = match (route.family.map(ApiFamily::host), host) {
            // A family on both hosts binds either; a project host binds its
            // project, which `verify` and `verify_addressing` hold the
            // command to.
            (Some(HostRoute::Global | HostRoute::Both), Some(HostTarget::Global)) => None,
            (Some(HostRoute::Project | HostRoute::Both), Some(HostTarget::Project(id))) => {
                Some(id.clone())
            }
            _ => return Err(ApiError::NotFound(NotFoundKind::Route)),
        };
        Ok(BoundCommand {
            command: route.command,
            project,
        })
    }

    /// The project binding: the method's command (`None` for a method the
    /// endpoint answers without one), held to `project`, the one the
    /// caller's credentials were checked for.
    pub(super) fn bind_project(
        &self,
        method: &Method,
        project: &ProjectId,
    ) -> Option<BoundCommand> {
        self.commands.of(method).map(|route| BoundCommand {
            command: route.command,
            project: Some(project.clone()),
        })
    }
}

#[derive(Clone)]
pub(super) struct BoundCommand {
    command: CommandName,
    project: Option<ProjectId>,
}

impl BoundCommand {
    fn verify_name<C: Handler>(&self) -> Result<(), ApiError> {
        if C::ENTRY.name() == self.command {
            Ok(())
        } else {
            Err(ApiError::internal("unexpected management command"))
        }
    }

    pub(super) fn verify<C: Handler>(&self, command: &C) -> Result<(), ApiError> {
        self.verify_name::<C>()?;
        let in_project = |project: &ProjectId| match command.target() {
            Target::Project(id) => id == *project,
            Target::Dataset(scope) => scope.project == *project,
            Target::Instance | Target::Organization(_) => false,
        };
        if let Some(project) = &self.project
            && !in_project(project)
        {
            return Err(ApiError::NotFound(NotFoundKind::Route));
        }
        Ok(())
    }

    /// An instance-level command (its requirement is the caller itself)
    /// that names `addressed`, a project outside the caller's tenancy as
    /// often as not: on a project host it must be the host's project.
    pub(super) fn verify_addressing<C: Handler>(
        &self,
        command: &C,
        addressed: Option<&ProjectId>,
    ) -> Result<(), ApiError> {
        self.verify_name::<C>()?;
        if command.target() != Target::Instance {
            return Err(ApiError::internal(
                "an addressing command targets the instance",
            ));
        }
        match (&self.project, addressed) {
            (Some(host), Some(project)) if host != project => {
                Err(ApiError::NotFound(NotFoundKind::Route))
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn management_admission_cannot_be_reused_for_another_project_or_command() {
        use liberty_manage::{datasets::AliasList, permissions};

        let AuthNeed::Management(route) = AuthNeed::management::<AliasList>() else {
            panic!("expected management admission");
        };
        let project = "p1".parse::<ProjectId>().unwrap();
        let host = HostTarget::Project(project.clone());
        let bound = route.bind(&Method::GET, Some(&host)).unwrap();
        bound.verify(&AliasList { project }).unwrap();
        assert!(
            bound
                .verify(&AliasList {
                    project: "p2".parse().unwrap()
                })
                .is_err()
        );
        assert!(bound.verify(&permissions::List {}).is_err());
        assert!(route.bind(&Method::GET, Some(&HostTarget::Cdn)).is_err());
        assert!(route.bind(&Method::GET, None).is_err());
    }

    #[test]
    fn a_collection_binds_post_to_create_and_other_methods_to_list() {
        use liberty_manage::Command as _;
        use liberty_manage::invites::{Create, List};

        let AuthNeed::Management(route) = AuthNeed::management_collection::<List, Create>() else {
            panic!("expected management admission");
        };
        let global = Some(&HostTarget::Global);
        let create = route.bind(&Method::POST, global).unwrap();
        assert_eq!(create.command, Create::ENTRY.name());
        let list = route.bind(&Method::GET, global).unwrap();
        assert_eq!(list.command, List::ENTRY.name());
        // Invitations are served on the global host only.
        let project = HostTarget::Project("p1".parse().unwrap());
        assert!(route.bind(&Method::POST, Some(&project)).is_err());
    }

    #[test]
    fn a_data_plane_path_runs_only_its_declared_methods() {
        use liberty_manage::Command as _;
        use liberty_manage::projects::Create;

        let need = AuthNeed::authenticated_or_management(MethodCommands::NONE.post::<Create>());
        let AuthNeed::AuthenticatedOrManagement { route, .. } = need else {
            panic!("expected a split admission");
        };
        assert!(route.runs(&Method::POST));
        assert!(!route.runs(&Method::GET));
        let create = route
            .bind(&Method::POST, Some(&HostTarget::Global))
            .unwrap();
        assert_eq!(create.command, Create::ENTRY.name());
        // On a project host the command's organization target is refused.
        let project = HostTarget::Project("p1".parse().unwrap());
        let bound = route.bind(&Method::POST, Some(&project)).unwrap();
        let command = Create {
            organization: "o1".parse().unwrap(),
            display_name: "P".to_owned(),
            create_default_cors_origin: true,
        };
        assert!(bound.verify(&command).is_err());
    }
}
