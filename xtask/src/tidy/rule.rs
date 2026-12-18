//! Every rule tidy enforces, by the id a [`crate::tidy::Finding`] reports.

use serde::{Serialize, Serializer};

/// Every rule tidy enforces.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, strum::Display, strum::IntoStaticStr,
)]
#[strum(serialize_all = "kebab-case")]
pub enum Rule {
    /// An internal dependency missing from the allowed-deps table, a non-dev
    /// dependency on the testkit, or an internal crate missing from the table.
    DependencyEdge,
    /// `core`, `groq` or `mendoza` depending on an async or I/O crate.
    IoFreeCrate,
    /// A test-only or migration feature of a member (`liberty-mendoza/testing`,
    /// `liberty-value/serde_json_convert`) enabled outside the member's own
    /// dev-dependency on itself (or a listed migrating crate).
    GatedFeature,
    /// An external dependency not inherited from `[workspace.dependencies]`, or
    /// an internal one not given by `path`.
    WorkspaceDependency,
    /// A member manifest without `[lints] workspace = true`.
    WorkspaceLints,
    /// An expectations file of a suite that is not a registered upstream suite.
    ExpectationsForbidden,
    /// Entries added to (or loosened in) an expectations file without bumping
    /// that suite's pin in `conformance/upstream.toml`.
    ExpectationsGrew,
    /// An expectation for a case the suite no longer has.
    StaleExpectation,
    /// `conformance/upstream.toml` missing, unreadable or with unknown keys.
    UpstreamManifest,
    /// No upstream, `origin/main` or `main` to compare against; `HEAD` was used.
    BaseFallback,
    /// More than 400 lines outside the test module.
    FileTooLong,
    /// More than 300 lines outside the test module. Ratcheted: counts one per
    /// line in the baseline, so a listed file may not grow.
    FileNearLimit,
    /// A function over 60 lines without a `// tidy: long-fn <reason>` line.
    /// Ratcheted: counts one per line in the baseline, so a listed file's
    /// long functions may not grow.
    #[strum(serialize = "fn-length")]
    FnTooLong,
    /// A `// tidy: long-fn <reason>` opt-out from `fn-length`. Each one is
    /// counted, so the opt-outs live in the shrink-only baseline.
    LongFnOk,
    /// A `mod.rs` line other than module declarations, non-glob `use`s,
    /// attributes and comments: `mod.rs` is only a table of contents.
    ModRsContent,
    /// A crate `src/lib.rs` line other than `//!` docs, `mod`, named `use`,
    /// attributes and comments: `lib.rs` is the crate's table of contents.
    LibRsContent,
    /// A `mod.rs` over 60 lines.
    ModRsTooLong,
    /// A module named `utils`, `helpers`, `common`, `misc`, `shared`, `types` or `base`.
    BannedName,
    /// A module nested more than 4 levels below `src/`.
    NestingTooDeep,
    /// More than 10 `.rs` files (besides `mod.rs`) in one directory.
    CrowdedDirectory,
    /// A directory of 8 or more `.rs` files that a `--changed`/`--file` run
    /// touches: a warning to group by sub-domain before the cap.
    FillingDirectory,
    /// A `pub use …::*` outside `prelude.rs` or `prelude/mod.rs`.
    GlobReexport,
    /// A `#[path = ...]` attribute: modules live where their name says.
    PathAttribute,
    /// An `#[ignore]` without a `"requires: <tool>"` reason.
    IgnoredTest,
    /// An `include!(...)` in product code: it can pull test code past the
    /// `tests` module rules, so modules are `mod` declarations only.
    IncludeMacro,
    /// `anyhow` as a normal dependency of a library (not server, xtask or benches).
    AnyhowScope,
    /// A `.rs` file in a package's `tests/` outside `tests/it/` and `tests/fixtures/`.
    TestOutsideIt,
    /// A product string literal naming a suite, a case id or a `conformance/` path.
    SuiteLeak,
    /// `cfg(test)`- or `cfg(debug_assertions)`-gated behaviour, or test/CI
    /// detection, in product code.
    TestSwitch,
    /// A value of a fact registered in `.config/facts.toml` outside its home.
    FactEcho,
    /// Code written twice: copied tokens or a near-copy of a function
    /// (jscpd, calibrated in `tidy/model/data/clones.rs`). Counted per file
    /// in the shrink-only baseline.
    NearDuplicate,
    /// A swallowed error: `Err(_)` arm without report, `.ok();`, `let _ =`,
    /// `_ =`, an error-discarding closure, a defaulted parse/read, an empty
    /// JavaScript `catch`.
    ErrorSwallow,
    /// A `// error-ok: <reason>` opt-out from `error-swallow`. Each one is
    /// counted, so the opt-outs live in the shrink-only baseline.
    #[strum(serialize = "error-ok")]
    ErrorOptOut,
    /// A pattern that warrants review, such as a debt marker, parsed
    /// Debug/Display output, a stringly error or a sentinel. A warning.
    PatternAudit,
    /// A `mod tests` not directly under `#[cfg(test)]`.
    TestsModuleCfg,
    /// A clippy or rustc diagnostic, from the lint stage. Baselined per lint:
    /// see [`Finding::baseline_rule`].
    Clippy,
    /// `.config/tidy-baseline.toml` is stale (count too high) or grew.
    Baseline,
    /// `.config/mutants-baseline.toml` grew versus the base revision, or
    /// dropped a seeded target.
    MutantsBaseline,
    /// A crate `.clippy.toml` that is not the root config plus the I/O-free
    /// template, or one on a crate not marked `io-free`.
    ClippyConfig,
    /// A visible root entry missing from the root allow-list.
    RootLayout,
    /// The store's `schema/current.sql` missing, or without its generated
    /// marker.
    SchemaSnapshot,
    /// A `.rs` file that does not lex or parse: the AST rules cannot judge it.
    RustParse,
    /// An audit row id that is no `<area>/<slug>` (nor a frozen legacy id),
    /// or one defined twice across the audit docs.
    AuditRowId,
    /// An audit table or row off the schema (header, cell count, severity,
    /// status), or a hand-typed `Counts:` line in an audit doc.
    AuditRowFormat,
    /// A `cargo xtask …` in a doc that names a subcommand or flag the CLI
    /// does not have.
    #[strum(serialize = "doc-commands")]
    DocCommand,
    /// A plan whose line 3 is not `Status: active` or `Status: done (<sha>)`.
    PlanStatus,
    /// A `lib.rs`, `main.rs` or `mod.rs` in an enforced tree whose `//!` map
    /// misses a child module or names one it does not declare.
    ModuleMap,
    /// A product or xtask `.rs` file with no items: a stub naming its
    /// `Owner:`. Counted in the shrink-only baseline.
    Placeholder,
    /// A crate's `public-api.txt` that is not the `pub` surface of its
    /// `src/lib.rs` (or is missing).
    PublicApi,
    /// A capability (`ScopeIssuer`, `is_authenticated`) named outside the
    /// crates that hold it.
    Capability,
    /// A `tracing` span or event field in product code that is not a key
    /// of the telemetry catalog (`liberty_core::telemetry::AttributeKey`).
    TelemetryAllowlist,
}

impl Rule {
    /// The rule's name in output.
    pub fn name(self) -> &'static str {
        self.into()
    }
}

impl Serialize for Rule {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name())
    }
}
