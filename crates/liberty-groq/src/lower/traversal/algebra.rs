//! The groq-js traversal algebra (`src/traversal.ts`): the four result
//! shapes and `traverseArray`/`traversePlain`/`traverseElement`/
//! `traverseProjection`, composed right to left by [`compose`]. A
//! line-by-line port; O(steps) per chain, at lowering or bind time only.

use super::chain::{Step, StepKind};
use crate::ir::{NestedElement, Node, NodeKind};
use crate::syntax::Span;
use crate::value::Value;

/// The four shapes of groq-js `TraversalResult.type`: whether the traversal
/// takes an array (`a-`) or a single value (`b-`), and whether it returns an
/// array (`-a`) or a single value (`-b`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    AA,
    AB,
    BA,
    BB,
}

/// groq-js `Traversal` (`(base) => ExprNode`) as data, applied once.
#[derive(Debug)]
enum Build {
    Identity,
    Step(Step),
    /// `join(a, b)`: `b(a(base))`.
    Join(Box<Build>, Box<Build>),
    /// `map(inner)`: `Map { base, expr: inner(This) }`.
    Map(Box<Build>),
    /// `flatMap(inner)`: `FlatMap { base, expr: inner(This) }`.
    FlatMap(Box<Build>),
}

struct Traversal {
    shape: Shape,
    build: Build,
}

/// Composes `steps` (in source order) on `base`: groq-js `parser.ts`
/// `traverse`.
pub(crate) fn compose(base: Node, array_base: bool, steps: Vec<Step>, span: Span) -> Node {
    let mut traversal = None;
    for step in steps.into_iter().rev() {
        let class = step.class();
        let build = Build::Step(step);
        traversal = Some(match class {
            Class::Plain => traverse_plain(build, traversal),
            Class::Element => traverse_element(build, traversal),
            Class::Array => traverse_array(build, traversal),
            Class::Projection => traverse_projection(build, traversal),
        });
    }
    if array_base {
        traversal = Some(traverse_array(Build::Identity, traversal));
    }
    match traversal {
        Some(traversal) => traversal.build.apply(base, span),
        None => base,
    }
}

enum Class {
    Plain,
    Element,
    Array,
    Projection,
}

fn join(a: Build, b: Build) -> Build {
    Build::Join(Box::new(a), Box::new(b))
}

/// groq-js `traversal.ts` `traverseArray`.
fn traverse_array(build: Build, right: Option<Traversal>) -> Traversal {
    let Some(right) = right else {
        return Traversal {
            shape: Shape::AA,
            build,
        };
    };
    let (shape, build) = match right.shape {
        Shape::AA => (Shape::AA, join(build, right.build)),
        Shape::AB => (Shape::AB, join(build, right.build)),
        Shape::BB => (Shape::AA, join(build, Build::Map(Box::new(right.build)))),
        Shape::BA => (
            Shape::AA,
            join(build, Build::FlatMap(Box::new(right.build))),
        ),
    };
    Traversal { shape, build }
}

/// groq-js `traversal.ts` `traversePlain`.
fn traverse_plain(build: Build, right: Option<Traversal>) -> Traversal {
    let Some(right) = right else {
        return Traversal {
            shape: Shape::BB,
            build,
        };
    };
    let shape = match right.shape {
        Shape::AA | Shape::BA => Shape::BA,
        Shape::AB | Shape::BB => Shape::BB,
    };
    Traversal {
        shape,
        build: join(build, right.build),
    }
}

/// groq-js `traversal.ts` `traverseElement`.
fn traverse_element(build: Build, right: Option<Traversal>) -> Traversal {
    let Some(right) = right else {
        return Traversal {
            shape: Shape::AB,
            build,
        };
    };
    let shape = match right.shape {
        Shape::AA | Shape::BA => Shape::AA,
        Shape::AB | Shape::BB => Shape::AB,
    };
    Traversal {
        shape,
        build: join(build, right.build),
    }
}

/// groq-js `traversal.ts` `traverseProjection`.
fn traverse_projection(build: Build, right: Option<Traversal>) -> Traversal {
    let Some(right) = right else {
        return Traversal {
            shape: Shape::BB,
            build,
        };
    };
    let (shape, build) = match right.shape {
        Shape::AA => (Shape::AA, join(Build::Map(Box::new(build)), right.build)),
        Shape::AB => (Shape::AB, join(Build::Map(Box::new(build)), right.build)),
        Shape::BA => (Shape::BA, join(build, right.build)),
        Shape::BB => (Shape::BB, join(build, right.build)),
    };
    Traversal { shape, build }
}

impl Build {
    /// Applies the traversal to `base`; `span` is the whole chain's.
    fn apply(self, base: Node, span: Span) -> Node {
        match self {
            Self::Identity => base,
            Self::Step(step) => step.apply(base),
            Self::Join(a, b) => {
                let inner = a.apply(base, span);
                b.apply(inner, span)
            }
            Self::Map(inner) => {
                let body = inner.apply(Node::new(NodeKind::This, span), span);
                Node::map(base, body, span)
            }
            Self::FlatMap(inner) => {
                let body = inner.apply(Node::new(NodeKind::This, span), span);
                Node::new(
                    NodeKind::FlatMap {
                        base: Box::new(base),
                        body: Box::new(body),
                    },
                    span,
                )
            }
        }
    }
}

impl Step {
    /// Which groq-js `traverse*` function composes this step.
    fn class(&self) -> Class {
        match self.kind {
            StepKind::Attribute(_) | StepKind::Deref => Class::Plain,
            StepKind::Element(_) => Class::Element,
            StepKind::Projection(..) => Class::Projection,
            StepKind::Slice { .. }
            | StepKind::Filter(_)
            | StepKind::ArrayCoerce
            | StepKind::ParamBracket(_)
            | StepKind::ParamSlice { .. } => Class::Array,
        }
    }

    /// The IR node of this step on `base`. A parameter step becomes a
    /// `ParamBracket` link of a deferred chain.
    pub(crate) fn apply(self, base: Node) -> Node {
        let base = Box::new(base);
        let kind = match self.kind {
            StepKind::Attribute(key) => NodeKind::AttributeAccess { base, key },
            StepKind::Deref => NodeKind::Deref { base },
            StepKind::Element(index) => NodeKind::ElementAccess {
                base,
                index,
                nested: NestedElement::Index,
            },
            StepKind::Slice { start, end } => NodeKind::Slice { base, start, end },
            StepKind::Filter(predicate) => NodeKind::Filter {
                base,
                predicate: Box::new(predicate),
            },
            StepKind::ArrayCoerce => NodeKind::ArrayCoerce(base),
            StepKind::Projection(object, non_object) => NodeKind::Projection {
                base,
                object,
                non_object,
            },
            StepKind::ParamBracket(index) => NodeKind::ParamBracket {
                base,
                index: Box::new(index),
            },
            StepKind::ParamSlice { lo, hi, end } => {
                let span = self.span;
                let carrier = Node::new(NodeKind::Const(Value::Null), span);
                NodeKind::ParamBracket {
                    base,
                    index: Box::new(Node::new(
                        NodeKind::InRange {
                            base: Box::new(carrier),
                            lo: Box::new(lo),
                            hi: Box::new(hi),
                            end,
                        },
                        span,
                    )),
                }
            }
        };
        Node::new(kind, self.span)
    }
}
