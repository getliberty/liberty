//! The GraphQL management routes' established wire answers to a refused
//! command ([`GraphqlAnswers`]), kept as clients have always seen them.

use liberty_core::DatasetScope;
use liberty_manage::{Error, Missing, TargetLevel};

use crate::error::{ApiError, NotFoundKind};
use crate::framework::Answers;

/// What each route answered when its target was missing, before it ran
/// through the pipeline: the store error its statement gave.
#[derive(Clone, Copy)]
pub(super) enum Route {
    /// `POST …/validate`: a missing dataset is `Dataset not found`; a
    /// missing project keeps the admission's `SIO-404-PNF`.
    Validate,
    /// `PUT`: the deploy statement finds no live dataset, missing project
    /// or not: `Dataset not found`.
    Deploy,
    /// `DELETE`: the delete finds no API, whatever is missing: `GraphQL
    /// API not found`.
    Undeploy,
}

/// A refused GraphQL command at `scope`, as `route` answers it.
pub(super) struct GraphqlAnswers {
    scope: DatasetScope,
    route: Route,
}

impl GraphqlAnswers {
    pub(super) fn new(scope: &DatasetScope, route: Route) -> Self {
        Self {
            scope: scope.clone(),
            route,
        }
    }
}

impl Answers for GraphqlAnswers {
    fn answer(&self, error: Error) -> Result<ApiError, Error> {
        let dataset = || ApiError::DatasetNotFound(self.scope.clone());
        let api = || ApiError::NotFound(NotFoundKind::GraphqlApi);
        match (self.route, error) {
            (Route::Validate, Error::NotFound(Missing::Target(TargetLevel::Dataset)))
            | (Route::Deploy, Error::NotFound(Missing::Target(_))) => Ok(dataset()),
            (Route::Undeploy, Error::NotFound(Missing::Target(_) | Missing::GraphqlApi)) => {
                Ok(api())
            }
            (_, other) => Err(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answered(route: Route, error: Error) -> Result<ApiError, Error> {
        let scope = DatasetScope {
            project: "p1".parse().unwrap(),
            dataset: "d1".parse().unwrap(),
        };
        GraphqlAnswers::new(&scope, route).answer(error)
    }

    fn missing(level: TargetLevel) -> Error {
        Error::NotFound(Missing::Target(level))
    }

    #[test]
    fn missing_targets_answer_as_each_route_always_did() {
        let dataset = |answer: Result<ApiError, Error>| matches!(answer, Ok(ApiError::DatasetNotFound(scope)) if scope.dataset.as_str() == "d1");
        let api = |answer: Result<ApiError, Error>| {
            matches!(answer, Ok(ApiError::NotFound(NotFoundKind::GraphqlApi)))
        };
        assert!(dataset(answered(
            Route::Validate,
            missing(TargetLevel::Dataset)
        )));
        assert!(matches!(
            answered(Route::Validate, missing(TargetLevel::Project)),
            Err(Error::NotFound(_))
        ));
        assert!(dataset(answered(
            Route::Deploy,
            missing(TargetLevel::Project)
        )));
        assert!(dataset(answered(
            Route::Deploy,
            missing(TargetLevel::Dataset)
        )));
        assert!(api(answered(
            Route::Undeploy,
            missing(TargetLevel::Dataset)
        )));
        assert!(api(answered(
            Route::Undeploy,
            missing(TargetLevel::Project)
        )));
        assert!(api(answered(
            Route::Undeploy,
            Error::NotFound(Missing::GraphqlApi)
        )));
    }

    #[test]
    fn other_refusals_get_the_admission_answer() {
        for route in [Route::Validate, Route::Deploy, Route::Undeploy] {
            assert!(matches!(
                answered(route, Error::NotFound(Missing::Role)),
                Err(Error::NotFound(Missing::Role))
            ));
        }
        assert!(matches!(
            answered(Route::Deploy, Error::NotFound(Missing::GraphqlApi)),
            Err(Error::NotFound(Missing::GraphqlApi))
        ));
    }
}
