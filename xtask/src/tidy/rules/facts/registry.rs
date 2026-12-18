//! The fact registry `.config/facts.toml`: each fact's home and how to read
//! its values there (a Rust `const`, read from the AST, or a TOML key), the
//! `[[exempt-key]]` lines, and the check that the registry only tightens
//! versus the base revision.

use std::collections::BTreeSet;

use anyhow::Context as _;
use quote::ToTokens as _;
use serde::Deserialize;
use syn::visit::Visit;

use crate::tidy::model::{History, RustFile};
use crate::tidy::{Finding, Rule};

/// The fact registry, relative to the workspace root.
pub(crate) const FACTS_PATH: &str = ".config/facts.toml";

/// Values shorter than this are too generic to search for.
pub(super) const MIN_VALUE_LEN: usize = 4;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub(super) struct Registry {
    /// Files (or directories, ending in `/`) that may repeat facts.
    #[serde(default)]
    pub(super) exempt: Vec<String>,
    /// Single TOML keys that may repeat facts.
    #[serde(default)]
    pub(super) exempt_key: Vec<ExemptKey>,
    #[serde(default)]
    pub(super) fact: Vec<Fact>,
}

/// One `key = …` line of a TOML `file` (a dotted `table.key` path).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ExemptKey {
    file: String,
    key: String,
}

impl ExemptKey {
    fn describe(&self) -> String {
        format!("{}:{}", self.file, self.key)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub(super) struct Fact {
    pub(super) name: String,
    /// The only file that may hold the values.
    pub(super) home: String,
    /// In a Rust home: the `const` whose string literals are the values.
    rust_const: Option<String>,
    /// In a TOML home: a dotted key path; `*` matches every key at that level.
    toml_key: Option<String>,
}

/// The lines of `path`'s `text` that hold an item `exempt` lists for it:
/// from its key to the end of its value, located by the TOML parser (so a
/// look-alike line inside another key's string is not exempt). A listed key
/// the file does not set exempts nothing.
pub(super) fn exempt_lines(
    exempt: &[ExemptKey],
    path: &str,
    text: &str,
) -> anyhow::Result<BTreeSet<u32>> {
    let keys: Vec<&str> = exempt
        .iter()
        .filter(|e| e.file == path)
        .map(|e| e.key.as_str())
        .collect();
    let mut lines = BTreeSet::new();
    if keys.is_empty() {
        return Ok(lines);
    }
    let document = toml::de::DeTable::parse(text).with_context(|| format!("parsing {path}"))?;
    for key in keys {
        if let Some(span) = item_span(document.get_ref(), key) {
            let line_of = |at: usize| {
                u32::try_from(1 + text[..at].matches('\n').count())
                    .with_context(|| format!("{path} has more lines than a u32 counts"))
            };
            lines.extend(line_of(span.start)?..=line_of(span.end)?);
        }
    }
    Ok(lines)
}

/// The byte span of the item at dotted `key` in `table`, key through value.
fn item_span(table: &toml::de::DeTable<'_>, key: &str) -> Option<std::ops::Range<usize>> {
    let (first, rest) = match key.split_once('.') {
        Some((first, rest)) => (first, Some(rest)),
        None => (key, None),
    };
    let (name, value) = table.iter().find(|(name, _)| name.get_ref() == first)?;
    match (rest, value.get_ref()) {
        (None, _) => Some(name.span().start..value.span().end),
        (Some(rest), toml::de::DeValue::Table(inner)) => item_span(inner, rest),
        (Some(_), _) => None,
    }
}

/// `exempt` names `path` itself, or a directory (ending in `/`) holding it.
pub(super) fn exempts(exempt: &str, path: &str) -> bool {
    path == exempt || (exempt.ends_with('/') && path.starts_with(exempt))
}

/// Exempt entries added and facts removed versus `base`, unless a decision
/// added or changed in the same diff names them (the exempt path; the
/// file and key of an exempt key; the fact's name).
pub(super) fn loosened(
    history: &History,
    base: &str,
    now: &Registry,
) -> anyhow::Result<Vec<Finding>> {
    let Some(text) = history.file_at(base, FACTS_PATH)? else {
        return Ok(Vec::new());
    };
    let before: Registry =
        toml::from_str(&text).with_context(|| format!("parsing {FACTS_PATH} at {base}"))?;
    // What the decisions this change adds or edits say: a loosening counts
    // as recorded only where one of them names it.
    let decisions = history.changed_texts(base, DECISIONS)?;
    let named = |words: &[&str]| {
        decisions
            .iter()
            .any(|text| words.iter().all(|word| text.contains(word)))
    };
    let old_exempt: BTreeSet<String> = before
        .exempt
        .iter()
        .cloned()
        .chain(before.exempt_key.iter().map(ExemptKey::describe))
        .collect();
    let names: BTreeSet<&str> = now.fact.iter().map(|f| f.name.as_str()).collect();
    let added_paths = now
        .exempt
        .iter()
        .filter(|e| !old_exempt.contains(*e) && !named(&[e.as_str()]))
        .cloned();
    let added_keys = now
        .exempt_key
        .iter()
        .filter(|k| {
            !old_exempt.contains(&k.describe()) && !named(&[k.file.as_str(), k.key.as_str()])
        })
        .map(ExemptKey::describe);
    let added = added_paths.chain(added_keys);
    let removed = before
        .fact
        .iter()
        .filter(|f| !names.contains(f.name.as_str()) && !named(&[f.name.as_str()]));
    let error = |what: String| {
        Finding::error(
            FACTS_PATH,
            Rule::FactEcho,
            format!(
                "{what} loosens the fact registry; record why in a decision in {DECISIONS} that names it (`cargo xtask new decision <slug>`) in the same change"
            ),
        )
    };
    Ok(added
        .map(|e| error(format!("new exempt `{e}`")))
        .chain(removed.map(|f| error(format!("removed fact `{}`", f.name))))
        .collect())
}

/// The decisions' directory: a registry loosening is recorded in a decision
/// there (`cargo xtask new decision`).
const DECISIONS: &str = "docs/decisions/";

/// The values of `fact`, read from its home: `rust` when the home is a
/// Rust file (parsed by the model), else its `text`.
pub(super) fn values(
    fact: &Fact,
    rust: Option<&RustFile>,
    text: &str,
) -> anyhow::Result<Vec<String>> {
    let values = match (&fact.rust_const, &fact.toml_key) {
        (Some(name), None) => {
            let file = rust
                .with_context(|| format!("fact `{}`: `rust-const` needs a Rust home", fact.name))?;
            const_strings(file, name)?
        }
        (None, Some(key)) => {
            let table: toml::Value = toml::from_str(text)?;
            let mut found = Vec::new();
            toml_values(&table, &key.split('.').collect::<Vec<_>>(), &mut found);
            found
        }
        _ => anyhow::bail!(
            "fact `{}` needs exactly one of `rust-const` or `toml-key` in {FACTS_PATH}",
            fact.name
        ),
    };
    Ok(values
        .into_iter()
        .filter(|v| v.len() >= MIN_VALUE_LEN)
        .collect())
}

fn toml_values(value: &toml::Value, key: &[&str], found: &mut Vec<String>) {
    let Some((first, rest)) = key.split_first() else {
        match value {
            toml::Value::String(s) => found.push(s.clone()),
            toml::Value::Integer(i) => found.push(i.to_string()),
            toml::Value::Array(items) => items.iter().for_each(|v| toml_values(v, key, found)),
            _ => {}
        }
        return;
    };
    let Some(table) = value.as_table() else {
        return;
    };
    for (name, child) in table {
        if *first == "*" || first == name {
            toml_values(child, rest, found);
        }
    }
}

/// The string literals of every `const <name>` in `file` (at any depth).
fn const_strings(file: &RustFile, name: &str) -> anyhow::Result<Vec<String>> {
    let ast = file.ast.as_ref().map_err(|failure| {
        anyhow::anyhow!("{}:{}: {}", file.path, failure.line, failure.message)
    })?;
    let mut finder = ConstStrings {
        name,
        found: Vec::new(),
    };
    finder.visit_file(ast);
    Ok(finder.found)
}

struct ConstStrings<'a> {
    name: &'a str,
    found: Vec<String>,
}

impl<'ast> Visit<'ast> for ConstStrings<'_> {
    fn visit_item_const(&mut self, item: &'ast syn::ItemConst) {
        if item.ident == self.name {
            strings(item.expr.to_token_stream(), &mut self.found);
        }
    }
}

/// The string literal values in `stream`, at any depth.
fn strings(stream: proc_macro2::TokenStream, found: &mut Vec<String>) {
    for tree in stream {
        match tree {
            proc_macro2::TokenTree::Literal(literal) => {
                if let syn::Lit::Str(s) = syn::Lit::new(literal) {
                    found.push(s.value());
                }
            }
            proc_macro2::TokenTree::Group(group) => strings(group.stream(), found),
            _ => {}
        }
    }
}
