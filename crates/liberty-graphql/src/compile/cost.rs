//! Pre-compilation `DoS` / cost checks against [`GraphqlLimits`]: field nesting
//! depth, fragment/inline-fragment nesting depth, alias count, and expanded
//! selection + fragment-step budget (stopping fragment-chain and DAG bombs in
//! O(`max_selections`) time).

use apollo_compiler::ExecutableDocument;
use apollo_compiler::executable::{Operation, Selection, SelectionSet};
use liberty_core::GraphqlLimits;

use super::limit::Limit;
use crate::error::CompileError;

struct Meter<'a> {
    document: &'a ExecutableDocument,
    limits: &'a GraphqlLimits,
    aliases: usize,
    selections: usize,
    steps: usize,
}

/// Checks `operation` against `limits` (depth, fragment depth, aliases, selections).
pub(super) fn check_operation_cost(
    document: &ExecutableDocument,
    operation: &Operation,
    limits: &GraphqlLimits,
) -> Result<(), CompileError> {
    let mut meter = Meter {
        document,
        limits,
        aliases: 0,
        selections: 0,
        steps: 0,
    };
    meter.walk(&operation.selection_set, 0, 0)
}

impl Meter<'_> {
    fn walk(
        &mut self,
        selection_set: &SelectionSet,
        field_depth: usize,
        frag_depth: usize,
    ) -> Result<(), CompileError> {
        for selection in &selection_set.selections {
            self.charge_step()?;
            match selection {
                Selection::Field(field) => self.visit_field(field, field_depth)?,
                Selection::InlineFragment(inline) => {
                    let next_frag = self.bump_frag_depth(frag_depth)?;
                    self.walk(&inline.selection_set, field_depth, next_frag)?;
                }
                Selection::FragmentSpread(spread) => {
                    let next_frag = self.bump_frag_depth(frag_depth)?;
                    if let Some(fragment) = spread.fragment_def(self.document) {
                        self.walk(&fragment.selection_set, field_depth, next_frag)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn visit_field(
        &mut self,
        field: &apollo_compiler::executable::Field,
        field_depth: usize,
    ) -> Result<(), CompileError> {
        self.selections += 1;
        Limit::Selections.check(self.selections, self.limits.max_selections)?;
        if field.alias.is_some() {
            self.aliases += 1;
            Limit::Aliases.check(self.aliases, self.limits.max_aliases)?;
        }
        let next_depth = field_depth + 1;
        Limit::Depth.check(next_depth, self.limits.max_depth)?;
        if !field.selection_set.selections.is_empty() {
            self.walk(&field.selection_set, next_depth, 0)?;
        }
        Ok(())
    }

    fn bump_frag_depth(&self, frag_depth: usize) -> Result<usize, CompileError> {
        let next = frag_depth + 1;
        Limit::Depth.check(next, self.limits.max_depth)?;
        Ok(next)
    }

    fn charge_step(&mut self) -> Result<(), CompileError> {
        self.steps += 1;
        Limit::Selections.check(self.steps, self.limits.max_selections)
    }
}
