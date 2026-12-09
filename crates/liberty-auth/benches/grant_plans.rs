//! Compile one live role after storage lookup. Each filter binds the
//! current user. Compare with the exact same uncached compiler.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use liberty_auth::{
    CompiledGrants, GrantCompiler, GrantSpec, Permission, PermissionSet, RoleDefinition, RoleName,
};

fn plans(c: &mut Criterion) {
    let project = "p1".parse().unwrap();
    for count in [1, 8] {
        let grants = (0..count)
            .map(|index| GrantSpec {
                filter: format!(r#"_type == "post{index}" && owner == $identity"#),
                permissions: PermissionSet::from_slice(&[Permission::Read, Permission::Update]),
            })
            .collect();
        let definition = RoleDefinition {
            name: RoleName::new("desk").unwrap(),
            title: "Desk".to_owned(),
            grants,
        };
        let compiler = GrantCompiler::default();
        let hot = || compiler.compile(&project, black_box(&definition)).unwrap();
        let uncached = || CompiledGrants::compile(black_box(&definition)).unwrap();
        assert_eq!(uncached(), hot());
        let mut group = c.benchmark_group(format!("custom-grants/{count}"));
        group.bench_function("uncached", |b| b.iter(uncached));
        group.bench_function("warm", |b| b.iter(hot));
    }
}

criterion_group!(benches, plans);
criterion_main!(benches);
