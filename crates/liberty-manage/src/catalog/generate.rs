//! The macros that turn the catalog's rows (`table`) into code: each row's
//! [`Command`](crate::Command) impl and catalog entry (`commands!`), its
//! target (`target!`), its output type (`output_type!`), its runner
//! (`dispatch!`), and the generated `Handler` of a row whose task has not
//! landed (`placeholder_handler!`). They expand in `table.rs`, whose imports
//! name the items they use.

/// The target of `$input` at level `$level`, and the level's name.
macro_rules! target {
    ($input:ident, instance) => {
        Target::Instance
    };
    ($input:ident, organization) => {
        Target::Organization($input.organization.clone())
    };
    ($input:ident, project) => {
        Target::Project($input.project.clone())
    };
    ($input:ident, dataset) => {
        Target::Dataset(DatasetScope {
            project: $input.project.clone(),
            dataset: $input.dataset.clone(),
        })
    };
    (level instance) => {
        TargetLevel::Instance
    };
    (level organization) => {
        TargetLevel::Organization
    };
    (level project) => {
        TargetLevel::Project
    };
    (level dataset) => {
        TargetLevel::Dataset
    };
}

/// The generated [`Handler`] of a row whose task has not landed.
macro_rules! placeholder_handler {
    (NotImplemented, $input:path) => {
        impl crate::Validate for $input {
            fn validate(&self) -> std::result::Result<(), crate::ValidationError> {
                Ok(())
            }
        }

        impl Handler for $input {
            fn subject(&self) -> Subject {
                Subject::from(self.target())
            }

            fn plan(&self) -> crate::Result<Change> {
                Err(Error::NotImplemented {
                    command: Self::ENTRY.name(),
                })
            }

            fn apply<'a>(
                self,
                _call: &'a Call<'a>,
                _tx: &'a mut ManageTx,
            ) -> BoxFuture<'a, crate::Result<Applied<NotImplemented>>> {
                Box::pin(std::future::ready(Err(Error::NotImplemented {
                    command: Self::ENTRY.name(),
                })))
            }
        }
    };
    ($output:tt, $input:path) => {};
}

/// Strip the grouping needed to pass a compound output as one token.
macro_rules! output_type {
    (($ty:ty)) => {
        $ty
    };
    ($ty:ident) => {
        $ty
    };
}

/// Content reads and writes use the dataset service after admission and policy
/// checks. Other commands execute in the management transaction.
macro_rules! dispatch {
    ($input:path) => {
        runner::<$input>
    };
    ($input:path, content) => {
        crate::service::content_runner::<$input>
    };
    ($input:path, content_write) => {
        crate::service::content_write_runner::<$input>
    };
    ($input:path, invitation) => {
        crate::service::invitation_runner::<$input>
    };
    ($input:path, groq_explain) => {
        crate::service::groq_explain_runner::<$input>
    };
}

/// Implements [`Command`] for every row and collects the rows.
macro_rules! commands {
    ($(
        $input:path => $output:tt, $name:literal, $effect:ident, $requires:expr,
        $level:ident, $route:expr, $exposure:expr $(, $via:ident)?;
    )*) => {
        $(
            placeholder_handler!($output, $input);

            impl Command for $input {
                type Output = output_type!($output);
                const ENTRY: CatalogEntry = CatalogEntry {
                    name: CommandName::new($name),
                    effect: Effect::$effect,
                    requires: $requires,
                    target_level: target!(level $level),
                    route: $route,
                    exposure: $exposure,
                    input_schema: || schemars::schema_for!($input),
                    output_schema: || schemars::schema_for!(Self::Output),
                    subschemas: |inputs, outputs| (
                        inputs.subschema_for::<$input>(),
                        outputs.subschema_for::<Self::Output>(),
                    ),
                    output_type: TypeId::of::<Self::Output>,
                    runner: dispatch!($input $(, $via)?),
                };

                fn target(&self) -> Target {
                    target!(self, $level)
                }
            }
        )*

        static CATALOG: &[CatalogEntry] = &[$(<$input as Command>::ENTRY),*];
    };
}
