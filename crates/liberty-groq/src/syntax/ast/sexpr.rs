//! A compact S-expression rendering of the surface AST, for tests and debugging.
//!
//! Attribute names print bare (`title`), literals as JSON-ish (`"a"`, `1`,
//! `null`), operators prefix (`(== a 1)`), and traversals by their postfix:
//! `(. a b)` attribute, `([] a)` array traversal, `(at a e)` bracket,
//! `(slice a (.. 0 2))`, `(project a {..})`, `(-> a)` / `(-> a b)` deref,
//! `(nested a sel)` selector.

use std::fmt::{self, Write};

use super::expr::{Expr, ExprKind, Range};
use super::func::{FuncCall, FuncDecl, Program};
use super::object::{ArrayElement, EntryKind, ObjectEntry};

/// Renders a whole query: one line per function declaration, then the body.
pub(crate) fn program_to_sexpr(program: &Program) -> String {
    let mut out = String::new();
    for decl in &program.decls {
        write_decl(&mut out, decl).unwrap_or(());
        out.push('\n');
    }
    write_expr(&mut out, &program.body).unwrap_or(());
    out
}

/// Renders one expression.
pub(crate) fn to_sexpr(expr: &Expr) -> String {
    let mut out = String::new();
    write_expr(&mut out, expr).unwrap_or(());
    out
}

fn write_decl(out: &mut String, decl: &FuncDecl) -> fmt::Result {
    let (ns, name, param) = (&decl.namespace.name, &decl.name.name, &decl.param.name);
    write!(out, "(fn {ns}::{name} (${param}) ")?;
    write_expr(out, &decl.body)?;
    out.push(')');
    Ok(())
}

fn write_expr(out: &mut String, expr: &Expr) -> fmt::Result {
    match &expr.kind {
        ExprKind::Null => out.push_str("null"),
        ExprKind::Bool(b) => write!(out, "{b}")?,
        ExprKind::Number(n) => write!(out, "{n}")?,
        ExprKind::Str(s) => write!(out, "{s:?}")?,
        ExprKind::Array(elements) => write_array(out, elements)?,
        ExprKind::Object(entries) => write_object(out, entries)?,
        ExprKind::Everything => out.push('*'),
        ExprKind::This => out.push('@'),
        ExprKind::Parent(n) => write_parent(out, *n),
        ExprKind::Param(name) => write!(out, "${name}")?,
        ExprKind::ThisAttr(name) => out.push_str(name),
        ExprKind::Group(inner) => node(out, "group", &[inner])?,
        ExprKind::Tuple(members) => write_tuple(out, members)?,
        ExprKind::Call(call) => write_call(out, call)?,
        ExprKind::PipeCall { base, call } => write_pipe(out, base, call)?,
        ExprKind::Unary { op, operand } => node(out, op.as_str(), &[operand])?,
        ExprKind::Binary { op, lhs, rhs } => node(out, op.as_str(), &[lhs, rhs])?,
        ExprKind::InRange { base, range } => with_range(out, "in", base, range)?,
        ExprKind::Order { dir, base } => node(out, dir.as_str(), &[base])?,
        ExprKind::Pair { cond, value } => node(out, "=>", &[cond, value])?,
        ExprKind::Attr { base, name } => {
            out.push_str("(. ");
            write_expr(out, base)?;
            write!(out, " {})", name.name)?;
        }
        ExprKind::ArrayTraversal(base) => node(out, "[]", &[base])?,
        ExprKind::Bracket { base, index } => node(out, "at", &[base, index])?,
        ExprKind::Slice { base, range } => with_range(out, "slice", base, range)?,
        ExprKind::Projection { base, entries } => {
            out.push_str("(project ");
            write_expr(out, base)?;
            out.push(' ');
            write_object(out, entries)?;
            out.push(')');
        }
        ExprKind::Deref { base, attr } => {
            out.push_str("(-> ");
            write_expr(out, base)?;
            if let Some(attr) = attr {
                write!(out, " {}", attr.name)?;
            }
            out.push(')');
        }
        ExprKind::Nested { base, selector } => node(out, "nested", &[base, selector])?,
    }
    Ok(())
}

/// `^`, `^.^`, …: `n` levels up.
fn write_parent(out: &mut String, n: u32) {
    out.push('^');
    for _ in 1..n {
        out.push_str(".^");
    }
}

fn write_tuple(out: &mut String, members: &[Expr]) -> fmt::Result {
    out.push_str("(tuple");
    for member in members {
        out.push(' ');
        write_expr(out, member)?;
    }
    out.push(')');
    Ok(())
}

fn write_pipe(out: &mut String, base: &Expr, call: &FuncCall) -> fmt::Result {
    out.push_str("(| ");
    write_expr(out, base)?;
    out.push(' ');
    write_call(out, call)?;
    out.push(')');
    Ok(())
}

fn node(out: &mut String, head: &str, children: &[&Expr]) -> fmt::Result {
    write!(out, "({head}")?;
    for child in children {
        out.push(' ');
        write_expr(out, child)?;
    }
    out.push(')');
    Ok(())
}

fn with_range(out: &mut String, head: &str, base: &Expr, range: &Range) -> fmt::Result {
    write!(out, "({head} ")?;
    write_expr(out, base)?;
    let dots = if range.inclusive { ".." } else { "..." };
    write!(out, " ({dots} ")?;
    write_expr(out, &range.lo)?;
    out.push(' ');
    write_expr(out, &range.hi)?;
    out.push_str("))");
    Ok(())
}

fn write_call(out: &mut String, call: &FuncCall) -> fmt::Result {
    out.push('(');
    if let Some(ns) = &call.namespace {
        write!(out, "{}::", ns.name)?;
    }
    out.push_str(&call.name.name);
    for arg in &call.args {
        out.push(' ');
        write_expr(out, arg)?;
    }
    out.push(')');
    Ok(())
}

fn write_array(out: &mut String, elements: &[ArrayElement]) -> fmt::Result {
    out.push('[');
    for (i, element) in elements.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        if element.splat {
            out.push_str("...");
        }
        write_expr(out, &element.value)?;
    }
    out.push(']');
    Ok(())
}

fn write_object(out: &mut String, entries: &[ObjectEntry]) -> fmt::Result {
    out.push('{');
    for (i, entry) in entries.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        match &entry.kind {
            EntryKind::Implicit(value) => write_expr(out, value)?,
            EntryKind::Keyed { key, value, .. } => {
                write!(out, "{key:?}: ")?;
                write_expr(out, value)?;
            }
            EntryKind::Splat(None) => out.push_str("..."),
            EntryKind::Splat(Some(value)) => {
                out.push_str("...");
                write_expr(out, value)?;
            }
            EntryKind::ConditionalSplat { cond, value } => {
                write_expr(out, cond)?;
                out.push_str(" => ");
                write_expr(out, value)?;
            }
        }
    }
    out.push('}');
    Ok(())
}
