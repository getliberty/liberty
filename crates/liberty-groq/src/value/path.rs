//! Path patterns: the value `path()` returns, matched by `in`.
//!
//! A path is a list of dot-separated segments, each `[A-Za-z0-9_][A-Za-z0-9_-]*`.
//! In a pattern, a `*` segment matches exactly one segment and `**` matches
//! one or more. A pattern with any other invalid segment matches nothing.
//!
//! The segment grammar is ported from groq-js (`Path.ts`). It is not yet
//! confirmed against the reference implementation: treat it as provisional
//! until the conformance runner passes the suite's 120 `path(` tests.
//!
//! Matching never allocates for patterns of up to 63 states: all-literal
//! patterns compare text, `prefix.*` and `prefix.**` (such as `drafts.**`)
//! check a prefix and scan the rest, and everything else runs a bitset NFA
//! over the path's segments.

use std::fmt;

/// A compiled path pattern such as `drafts.**`.
#[derive(Clone, PartialEq, Eq)]
pub struct PathPattern {
    source: Box<str>,
    matcher: Matcher,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Matcher {
    /// The pattern holds an invalid segment.
    Never,
    /// Only literal segments: the path must equal the source.
    Exact,
    /// Literal segments (`prefix`, ending in `.` unless empty), then one
    /// wildcard segment.
    Prefix { prefix_len: usize, tail: Tail },
    /// Anything else.
    General(Box<[Step]>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tail {
    /// `*`
    One,
    /// `**`
    OneOrMore,
}

/// An NFA step; `**` compiles to `Any` followed by `AnyRepeat`.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    Literal(Box<str>),
    Any,
    /// Zero or more segments.
    AnyRepeat,
}

impl PathPattern {
    /// Compiles `source`. Never fails: an invalid pattern simply matches no path.
    pub fn new(source: &str) -> Self {
        Self {
            source: source.into(),
            matcher: Matcher::compile(source),
        }
    }

    /// The pattern text, which is also its JSON form.
    pub fn as_str(&self) -> &str {
        &self.source
    }

    /// The text `parts` joined with `.`: its length, and the bytes a
    /// pattern compiled from it holds at most: its source, the literals of
    /// its steps (no longer than the source) and two steps per segment
    /// (`**` compiles to two). Measured before [`new`](Self::new) builds
    /// it, to charge both (SEC-1). `O(len)`, allocating nothing.
    pub(crate) fn measure(parts: &[&str]) -> (usize, usize) {
        let separators = parts.len().saturating_sub(1);
        let len = parts
            .iter()
            .map(|part| part.len())
            .fold(separators, usize::saturating_add);
        let segments = parts
            .iter()
            .map(|part| part.bytes().filter(|&byte| byte == b'.').count() + 1)
            .fold(0, usize::saturating_add);
        let steps = segments.saturating_mul(2).saturating_mul(size_of::<Step>());
        let held = size_of::<Self>()
            .saturating_add(len.saturating_mul(2))
            .saturating_add(steps);
        (len, held)
    }

    /// Units of work [`matches`](Self::matches) does on a path of
    /// `path_len` bytes: its bytes, and for a general pattern one matcher
    /// step per segment and pattern step (at most `path_len / 2 + 1`
    /// segments). `O(1)`.
    pub(crate) fn match_units(&self, path_len: usize) -> usize {
        match &self.matcher {
            Matcher::Never => 0,
            Matcher::Exact | Matcher::Prefix { .. } => path_len,
            Matcher::General(steps) => {
                path_len.saturating_add((path_len / 2 + 1).saturating_mul(steps.len()))
            }
        }
    }

    /// Whether `path` is a valid path matched by this pattern.
    pub fn matches(&self, path: &str) -> bool {
        match &self.matcher {
            Matcher::Never => false,
            Matcher::Exact => path == &*self.source,
            Matcher::Prefix { prefix_len, tail } => {
                let prefix = self.source.get(..*prefix_len).unwrap_or_default();
                path.strip_prefix(prefix).is_some_and(|rest| match tail {
                    Tail::One => is_valid_segment(rest),
                    Tail::OneOrMore => is_valid_path(rest),
                })
            }
            Matcher::General(steps) => run_nfa(steps, path),
        }
    }
}

impl Matcher {
    fn compile(source: &str) -> Self {
        let mut steps = Vec::new();
        for part in source.split('.') {
            match part {
                "*" => steps.push(Step::Any),
                "**" => steps.extend([Step::Any, Step::AnyRepeat]),
                _ if is_valid_segment(part) => steps.push(Step::Literal(part.into())),
                _ => return Self::Never,
            }
        }
        let literals = steps
            .iter()
            .take_while(|step| matches!(step, Step::Literal(_)))
            .count();
        let tail = match &steps[literals..] {
            [] => return Self::Exact,
            [Step::Any] => Tail::One,
            [Step::Any, Step::AnyRepeat] => Tail::OneOrMore,
            _ => return Self::General(steps.into()),
        };
        // Every literal segment and its dot precede the wildcard.
        let prefix_len = steps[..literals]
            .iter()
            .map(|step| match step {
                Step::Literal(text) => text.len() + 1,
                Step::Any | Step::AnyRepeat => 0,
            })
            .sum();
        Self::Prefix { prefix_len, tail }
    }
}

/// Simulates the NFA of `steps` over the segments of `path`. State `i` means
/// "`steps[..i]` matched"; state `steps.len()` accepts.
fn run_nfa(steps: &[Step], path: &str) -> bool {
    let words = (steps.len() + 1).div_ceil(64);
    let mut inline = [0u64; 2];
    let mut heap = Vec::new();
    let buffer: &mut [u64] = if words == 1 {
        &mut inline
    } else {
        heap.resize(2 * words, 0);
        &mut heap
    };
    let (mut current, mut next) = buffer.split_at_mut(words);
    set(current, 0);
    close(steps, current);
    for part in path.split('.') {
        if !is_valid_segment(part) {
            return false;
        }
        next.fill(0);
        for (i, step) in steps.iter().enumerate() {
            if !get(current, i) {
                continue;
            }
            match step {
                Step::Literal(text) if **text == *part => set(next, i + 1),
                Step::Any => set(next, i + 1),
                Step::AnyRepeat => set(next, i),
                Step::Literal(_) => {}
            }
        }
        close(steps, next);
        if next.iter().all(|word| *word == 0) {
            return false;
        }
        std::mem::swap(&mut current, &mut next);
    }
    get(current, steps.len())
}

/// Adds the states reachable through `AnyRepeat` matching zero segments.
fn close(steps: &[Step], states: &mut [u64]) {
    for (i, step) in steps.iter().enumerate() {
        if *step == Step::AnyRepeat && get(states, i) {
            set(states, i + 1);
        }
    }
}

fn get(states: &[u64], i: usize) -> bool {
    states
        .get(i / 64)
        .is_some_and(|word| word & (1 << (i % 64)) != 0)
}

fn set(states: &mut [u64], i: usize) {
    if let Some(word) = states.get_mut(i / 64) {
        *word |= 1 << (i % 64);
    }
}

fn is_valid_path(path: &str) -> bool {
    path.split('.').all(is_valid_segment)
}

fn is_valid_segment(segment: &str) -> bool {
    let mut bytes = segment.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric() || first == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl fmt::Debug for PathPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "path({:?})", self.source)
    }
}

impl fmt::Display for PathPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.source)
    }
}

#[cfg(test)]
mod tests {
    use super::{Matcher, PathPattern, Tail, is_valid_segment};

    fn matches(pattern: &str, path: &str) -> bool {
        PathPattern::new(pattern).matches(path)
    }

    #[test]
    fn literal_patterns_match_themselves() {
        assert!(matches("a.b.c", "a.b.c"));
        assert!(matches("drafts.foo", "drafts.foo"));
        assert!(!matches("a.b", "a.b.c"));
        assert!(!matches("a.b.c", "a.b"));
        assert!(!matches("a.b", "a.c"));
    }

    #[test]
    fn single_star_matches_one_segment() {
        assert!(matches("a.*", "a.b"));
        assert!(matches("*", "a"));
        assert!(matches("*.b.*", "a.b.c"));
        assert!(!matches("a.*", "a"));
        assert!(!matches("a.*", "a.b.c"));
        assert!(!matches("*", "a.b"));
    }

    #[test]
    fn double_star_matches_one_or_more_segments() {
        assert!(matches("a.**", "a.b"));
        assert!(matches("a.**", "a.b.c.d"));
        assert!(matches("**", "a"));
        assert!(matches("**.c", "a.b.c"));
        assert!(matches("a.**.d", "a.b.c.d"));
        assert!(matches("**.**", "a.b"));
        assert!(!matches("a.**", "a"));
        assert!(!matches("**.**", "a"));
        assert!(!matches("a.**.d", "a.d"));
    }

    #[test]
    fn invalid_paths_never_match() {
        assert!(!matches("**", ""));
        assert!(!matches("**", "a..b"));
        assert!(!matches("**", ".a"));
        assert!(!matches("**", "-a"));
        assert!(!matches("**", "a b"));
        assert!(matches("**", "a-b._c"));
        assert!(matches("**", "0"));
    }

    #[test]
    fn invalid_patterns_never_match() {
        assert!(!matches("a.b*", "a.bc"));
        assert!(!matches("a..b", "a..b"));
        assert!(!matches("", ""));
        assert!(!matches("a.***", "a.b"));
        assert!(!matches("a.(b|c)", "a.b"));
    }

    #[test]
    fn text_forms_are_the_source() {
        let pattern = PathPattern::new("a.**");
        assert_eq!(pattern.as_str(), "a.**");
        assert_eq!(pattern.to_string(), "a.**");
        assert_eq!(format!("{pattern:?}"), "path(\"a.**\")");
    }

    #[test]
    fn common_shapes_take_allocation_free_fast_paths() {
        assert_eq!(PathPattern::new("a.b").matcher, Matcher::Exact);
        assert_eq!(
            PathPattern::new("drafts.**").matcher,
            Matcher::Prefix {
                prefix_len: 7,
                tail: Tail::OneOrMore
            }
        );
        assert_eq!(
            PathPattern::new("a.b.*").matcher,
            Matcher::Prefix {
                prefix_len: 4,
                tail: Tail::One
            }
        );
        assert_eq!(
            PathPattern::new("**").matcher,
            Matcher::Prefix {
                prefix_len: 0,
                tail: Tail::OneOrMore
            }
        );
        assert!(matches!(
            PathPattern::new("*.b").matcher,
            Matcher::General(_)
        ));
        assert_eq!(PathPattern::new("a.b-").matcher, Matcher::Exact);
        assert_eq!(PathPattern::new("a.-b").matcher, Matcher::Never);
    }

    #[test]
    fn prefix_fast_path_requires_the_dot() {
        assert!(!matches("drafts.**", "draftsx.a"));
        assert!(!matches("drafts.**", "drafts."));
        assert!(!matches("drafts.**", "drafts"));
        assert!(!matches("drafts.*", "drafts.a.b"));
        assert!(matches("drafts.*", "drafts.a-b"));
    }

    #[test]
    fn long_patterns_use_a_wider_bitset() {
        let segments = vec!["*"; 70].join(".");
        let path = vec!["x"; 70].join(".");
        assert!(matches(
            &format!("a.{segments}.**"),
            &format!("a.{path}.y.z")
        ));
        assert!(!matches(&format!("a.{segments}.**"), &format!("a.{path}")));
    }

    /// The straightforward segment DP, kept as a reference for the NFA.
    fn reference(pattern: &str, path: &str) -> bool {
        let pattern: Vec<&str> = pattern.split('.').collect();
        let parts: Vec<&str> = path.split('.').collect();
        if !parts.iter().all(|p| is_valid_segment(p))
            || !pattern
                .iter()
                .all(|p| matches!(*p, "*" | "**") || is_valid_segment(p))
        {
            return false;
        }
        let mut reachable = vec![false; parts.len() + 1];
        reachable[0] = true;
        for segment in pattern {
            let mut next = vec![false; parts.len() + 1];
            for (j, part) in parts.iter().enumerate() {
                next[j + 1] = match segment {
                    "*" => reachable[j],
                    "**" => reachable[j] || next[j],
                    literal => reachable[j] && literal == *part,
                };
            }
            reachable = next;
        }
        reachable[parts.len()]
    }

    #[test]
    fn agrees_with_the_reference_on_all_small_cases() {
        let atoms = ["a", "b", "*", "**"];
        let mut patterns = vec![String::new()];
        for _ in 0..4 {
            let longer: Vec<String> = patterns
                .iter()
                .flat_map(|p| {
                    atoms.iter().map(move |a| {
                        if p.is_empty() {
                            (*a).to_owned()
                        } else {
                            format!("{p}.{a}")
                        }
                    })
                })
                .collect();
            patterns.extend(longer);
        }
        patterns.sort();
        patterns.dedup();
        let paths = ["a", "b", "a.b", "a.a.b", "b.a.b.a", "a.b.a.b.a", "a..b", ""];
        for pattern in &patterns {
            for path in paths {
                assert_eq!(
                    matches(pattern, path),
                    reference(pattern, path),
                    "{pattern} ~ {path}"
                );
            }
        }
    }
}
