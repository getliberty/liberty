//! Shared document and identity builders for grant integration tests.

use std::sync::Arc;

use liberty_auth::{Identity, Role, User};
use liberty_core::DatasetScope;
use liberty_groq::{Key, Object, Value};

pub(super) fn scope(project: &str, dataset: &str) -> DatasetScope {
    DatasetScope {
        project: project.parse().unwrap(),
        dataset: dataset.parse().unwrap(),
    }
}

pub(super) fn default_scope() -> DatasetScope {
    scope("p1", "d1")
}

pub(super) fn obj(fields: &[(&str, Value)]) -> Value {
    let mut map = Object::with_capacity(fields.len());
    for (key, value) in fields {
        map.insert(Key::from(*key), value.clone());
    }
    Value::Object(Arc::new(map))
}

pub(super) fn s(text: &str) -> Value {
    Value::String(Arc::from(text))
}

pub(super) fn doc(id: &str, ty: &str) -> Value {
    obj(&[("_id", s(id)), ("_type", s(ty))])
}

pub(super) fn user_identity(id: &str) -> Identity {
    Identity {
        user: Some(User::dev(id, "User", "user@example.test", "test")),
        role: Role::Editor,
        role_names: [].into(),
    }
}
