//! Management permissions render and parse with Sanity's names.

use liberty_manage::{Action, Resource, ResourcePermission};

#[test]
fn resource_permissions_render_sanity_names() {
    let cors_read = ResourcePermission {
        resource: Resource::ProjectCors,
        action: Action::Read,
    };
    assert_eq!(cors_read.to_string(), "sanity.project.cors/read");
    assert_eq!(Action::DeployStudio.name(), "deployStudio");
    for &resource in Resource::ALL {
        assert!(resource.name().starts_with("sanity."), "{resource:?}");
        for &action in Action::ALL {
            let permission = ResourcePermission { resource, action };
            assert_eq!(
                permission.to_string().parse::<ResourcePermission>(),
                Ok(permission)
            );
        }
    }
    assert!(
        "sanity.project.cors/fly"
            .parse::<ResourcePermission>()
            .is_err()
    );
    assert!(
        "liberty.instance/read"
            .parse::<ResourcePermission>()
            .is_err()
    );
}
