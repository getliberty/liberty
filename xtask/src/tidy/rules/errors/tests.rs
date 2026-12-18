//! Tests of the `error-swallow` rule: each bypass is rejected, legitimate
//! code passes.

use super::ErrorSwallow;
use crate::tidy::rules::fixture;
use crate::tidy::{Finding, Rule};

fn findings(path: &str, text: &str) -> Vec<Finding> {
    fixture::findings(&ErrorSwallow, &[(path, text)])
}

/// The lines of the `error-swallow` findings.
fn lines(path: &str, text: &str) -> Vec<u32> {
    findings(path, text)
        .iter()
        .filter(|f| f.rule == Rule::ErrorSwallow)
        .filter_map(|f| f.line)
        .collect()
}

pub(super) fn rejects(cases: &[&str]) {
    let missed: Vec<&&str> = cases
        .iter()
        .filter(|bad| lines("crates/a/src/lib.rs", bad).is_empty())
        .collect();
    assert!(missed.is_empty(), "not reported: {missed:#?}");
}

pub(super) fn accepts(cases: &[&str]) {
    for ok in cases {
        assert_eq!(findings("crates/a/src/lib.rs", ok), vec![], "{ok}");
    }
}

#[test]
fn rejects_each_swallowing_pattern() {
    for bad in [
        "fn a() { match x() { Ok(v) => v, Err(_) => 0 } }",
        "fn a() { match x() {\n    Ok(v) => v,\n    Err(_) => {\n        0\n    }\n} }",
        "fn a() { std::fs::remove_file(p).ok(); }",
        "fn a() { let _ = std::fs::remove_file(p); }",
        "fn a() { let n = s.parse::<u32>().unwrap_or(0); }",
        "fn a() { let v = std::env::var(\"X\").unwrap_or_default(); }",
        "fn a() { let v = f().unwrap_or_else(|_| 1); }",
    ] {
        assert!(!lines("crates/a/src/lib.rs", bad).is_empty(), "{bad}");
        assert!(!lines("xtask/src/lib.rs", bad).is_empty(), "{bad}");
    }
}

#[test]
fn closes_the_round_two_bypasses() {
    rejects(&[
        // Named and rest bindings drop the error just as `_` does.
        "fn a() { match x() { Ok(v) => v, Err(_e) => 0 } }",
        "fn a() { match x() { Ok(v) => v, Err(..) => 0 } }",
        // Destructuring assignment silences `unused_must_use` too.
        "fn a() {\n    _ = f();\n}",
        "fn a() { _ = f(|x| match x { A => 1 }); }",
        "fn a() { let _: Result<(), E> = f(); }",
        // Error-ignoring closures.
        "fn a() { let v = f().unwrap_or_else(|_e| 1); }",
        "fn a() { let v = std::env::var(\"X\").map_or_else(|_| d(), P::from); }",
        "fn a() -> Result<(), ()> { f().map_err(|_| ())?; }",
        "fn a() -> Result<(), ()> { f().map_err(|_e| {})?; }",
        // `|_name|` is clippy `map_err_ignore`'s escape hatch.
        "fn a() -> R { f().map_err(|_e| E::new())?; }",
        "fn a() { let v = f().or_else(|_| g()); }",
        "fn a() { let n = f().ok().unwrap_or(0); }",
        "fn a() { let n = u8::try_from(x).map_or(0, |v| v); }",
        // A comment mentioning an error reports nothing.
        "fn a() { match x() { Ok(v) => v, Err(_) => 0, // Error ignored\n} }",
        "fn a() { match x() { Ok(v) => v, Err(_) => 0 } } // return Err(e)",
    ]);
    let split = "fn a() {\n    let n = s\n        .parse::<u32>()\n        .unwrap_or(0);\n}";
    assert_eq!(
        lines("crates/a/src/lib.rs", split),
        [4],
        "reported where the default is taken"
    );
}

#[test]
fn closes_the_round_three_bypasses() {
    rejects(&[
        // `drop` and named `_` bindings discard a `Result` silently.
        "fn a() { drop(std::fs::remove_file(p)); }",
        "fn a() { let _e = f(); }",
        "fn a() { let _e: R = f(); }",
        "fn a() { f().unwrap_or_else(drop); }",
        "fn a() -> R { f().map_err(drop)?; }",
        "fn a() { f().map_or_else(std::mem::drop, g); }",
        // Patterns that match every error.
        "fn a() { match x() { Ok(v) => v, Err(E { .. }) => fb() } }",
        "fn a() { match x() { Ok(v) => v, Err(io::Error { kind: _k, .. }) => fb() } }",
        "fn a() { match x() { Ok(v) => v, Err(ref _e) => fb() } }",
        "fn a() { match x() { Ok(v) => v, Err(_e @ E::A | _e @ E::B) => fb() } }",
        "fn a() { match x() { Ok(v) => v, _ => fb() } }",
        "fn a() { match x() {\n    _ => fb(),\n    Ok(v) => v,\n} }",
        // A guard does not make the arm report.
        "fn a() { match x() { Ok(v) => v, Err(_) if c => 0, Err(e) => g(e) } }",
        "fn a() { match x() { Ok(v) => v, _ if c => 0, Err(e) => g(e) } }",
        // A block comment mentioning an error reports nothing.
        "fn a() { match x() { Ok(v) => v, Err(_) => /* Err( */ 0 } }",
        "fn a() { match x() { Ok(v) => v, Err(_) => /* multi\n line ? */ 0 } }",
    ]);
}

#[test]
fn closes_the_round_four_bypasses() {
    rejects(&[
        // Dropping the error the arm or closure bound.
        "fn a() { match x() { Ok(v) => v, Err(e) => { drop(e); 0 } } }",
        "fn a() { let v = f().unwrap_or_else(|e| { drop(e); 1 }); }",
        "fn a() { let v = f().map_err(|error| std::mem::drop(error)); }",
        // A tuple struct matches every error.
        "struct Wrapper(io::Error);\nfn a() { match x() { Ok(v) => v, Err(Wrapper(_)) => 0 } }",
        "struct Wrapper(io::Error);\nfn a() { match x() { Ok(v) => v, Err(Wrapper(..)) => 0 } }",
    ]);
    accepts(&[
        // A variant the file imports names one error.
        "use E::Io;\nfn a() { match x() { Ok(v) => v, Err(Io(_)) => fb(), Err(e) => g(e) } }",
        "struct Wrapper(io::Error);\nfn a() { match x() { Ok(v) => v, Err(Wrapper(e)) => g(e) } }",
        "fn a() { match x() { Err(e) => g(e), Ok(v) => drop(v) } }",
    ]);
}

/// The bypasses of the line lexer that the AST closes (B3).
#[test]
fn closes_the_lexer_bypasses() {
    rejects(&[
        // A raw string that looks like a test module hid what followed it.
        "const S: &str = r\"\n#[cfg(test)]\nmod tests {\n\";\npub fn a() { f().ok(); }\nconst T: &str = r\"\n}\n\";\n",
        // Quotes inside raw strings and char literals hid the rest of the line.
        "fn a() { let q = r#\"a\"b\"#; f().ok(); }",
        "fn a() { let q = '\"'; f().ok(); }",
        // A tuple struct declared in another file is still a catch-all.
        "fn a() { match x() { Ok(v) => v, Err(Wrapper(_)) => 0 } }",
        "fn a() { match x() { Ok(v) => v, Err(io::Wrapper(Inner(_))) => 0 } }",
        // An error bound and then discarded through a name or `forget`.
        "fn a() { match x() { Ok(v) => v, Err(e) => { let _x = e; 0 } } }",
        "fn a() { match x() { Ok(v) => v, Err(e) => { let _ = e; 0 } } }",
        "fn a() { match x() { Ok(v) => v, Err(e) => { std::mem::forget(e); 0 } } }",
        "fn a() { if let Err(e) = x() { drop(e); } }",
        "fn a() { forget(std::fs::remove_file(p)); }",
        // Swallows inside macro arguments and block macros.
        "fn a() { println!(\"{}\", s.parse::<u8>().unwrap_or(0)); }",
        "fn a() { tokio::select! { _ = t.recv() => { f().ok(); } } }",
        "fn a() { m! { match x() { Ok(v) => v, Err(_) => 0 } } }",
    ]);
    accepts(&[
        // Test code is found by its attribute, on any item.
        "#[cfg(test)]\nfn helper() { f().ok(); }",
        "struct A;\nimpl A {\n    #[cfg(test)]\n    fn helper() { f().ok(); }\n}",
        "#[cfg(test)]\npub(crate) mod fixtures {\n    fn a() { f().ok(); }\n}",
        // A string that reads like a swallow is data.
        "fn a() -> &'static str { \"x.ok(); let _ = f();\" }",
    ]);
}

#[test]
fn closes_the_b3_review_gaps() {
    rejects(&[
        // C1: a `macro_rules!` body is code once expanded.
        "macro_rules! m { ($e:expr) => { $e.ok(); }; }",
        "macro_rules! m { ($e:expr) => { match $e { Ok(v) => v, Err(_) => 0 } }; }",
        "macro_rules! m { ($($e:expr),*) => { $( let _ = $e.run(); )* }; }",
        // C2: a tuple struct of the file is a type, whatever the globs.
        "use std::cmp::Ordering::*;\nstruct Wrapper(io::Error);\nfn a() { match x() { Ok(v) => v, Err(Wrapper(_)) => 0 } }",
        // I3: discarding a binding that may hold a `Result`.
        "fn a() { let r = f(); let _r = r; }",
        "fn a() { let r = f(); let _ = r; }",
        // Path-form fallible calls.
        "fn a() { let n = str::parse::<u8>(s).unwrap_or(0); }",
        "fn a() { let n = u8::from_str_radix(s, 16).unwrap_or(0); }",
        "fn a() { let n = s.parse::<u8>().map_or(0, |v| v); }",
        // An empty `if let Err(_e)` body drops the error.
        "fn a() { if let Err(_e) = f() {} }",
        "fn a() { if let Err(_) = f() {} else { g(); } }",
    ]);
    accepts(&[
        "macro_rules! m { ($e:expr) => { $e? }; }",
        "macro_rules! m { ($e:expr) => { match $e { Ok(v) => v, Err(e) => return Err(e.into()) } }; }",
        "use std::cmp::Ordering::*;\nfn a() { match x() { Ok(v) => v, Err(Less) => 0, Err(e) => g(e) } }",
        "fn a() { let _unused = 5; let _ = CONFIG; }",
        "fn a() { if let Err(e) = f() { report(e); } }",
        "fn a() { let v = DateTime::parse(&t).map_or(Value::Null, Value::from); }",
    ]);
}

#[test]
fn accepts_reported_errors_and_plain_code() {
    accepts(&[
        "fn a() -> R { match x() { Ok(v) => v, Err(_) => return Err(E) } }",
        "fn a() { match x() {\n    Ok(v) => (v, 1),\n    Err(_) => (\n        0,\n        ApiError::refused_host(),\n    ),\n} }",
        "fn a() { match x() { Ok(v) => v, Err(_) => bail!(\"no x\") } }",
        "fn a() -> R { match x() { Ok(v) => v, Err(_e) => Err(Error::Bad)? } }",
        // The vendor-dir shape: only `NotPresent` defaults, other errors propagate.
        "fn a() -> R { match std::env::var(\"X\") {\n    Ok(d) => Ok(d.into()),\n    Err(std::env::VarError::NotPresent) => Ok(fallback()),\n    Err(error) => Err(error).context(\"X\"),\n} }",
        "fn a() { let v = map.get(k).copied().unwrap_or(0); }",
        "fn a() { let v = o.unwrap_or_else(|| 1); let m = o.map_or_else(|| 0, |v| v); }",
        "fn a() { match k { _ => 1 } }",
        "fn a() { let f = |_| 1; x = y.ok(); let v: Vec<u8> = w.ok(); }",
        "fn a() -> Option<u8> { let v = s.parse::<u8>().ok()?; Some(v) }",
        "fn a() { if a == b { c(); } }",
        // Still an error (clippy `map_err_ignore` asks to keep the cause).
        "fn a() -> R { f().map_err(|_| E::new())?; }",
        // A specific error is a typed decision, not a catch-all.
        "fn a() { match x() { Ok(v) => v, Err(E::NotFound) => fb(), Err(e) => g(e) } }",
        "fn a() { match x() { Ok(v) => v, Err(E::Io(_)) => fb(), Err(e) => g(e) } }",
        "fn a() { match x() { Ok(v) => v, Err(E { code: 5, .. }) => fb(), Err(e) => g(e) } }",
        "fn a() { match x() { Ok(v) => v, Err(E::Parse { .. } | Self::Bad { .. }) => fb(), Err(e) => g(e) } }",
        // `_` arms outside a `Result` match, and `_` that propagates.
        "fn a() { match k { Some(1) => 1, _ => fb() } }",
        "fn a() { match k { A => Ok(1), _ => fb() } }",
        "fn a() -> R { match x() { Ok(v) => v, _ => return Err(E) } }",
        "fn a() { if let Err(_) = x() { g() } let m = matches!(r, Err(_) if c); }",
        "fn a() { match x() { Ok(v) => v, Err(e) if c => Err(e)?, Err(e) => g(e) } }",
        // Dropping a guard or a value, and naming a propagated value.
        "fn a() { drop(guard); drop(out); }",
        "fn a() -> R { let _guard = lock.acquire()?; Ok(()) }",
        "fn a() { let f = |x| drop(x); g(f); }",
        "fn a() { v.map_err(drop_guard)?; }",
        // A `select!` arm binds nothing and discards nothing.
        "async fn a() { tokio::select! {\n    _ = interrupt.recv() => {}\n    _ = t.recv() => {}\n} }",
    ]);
}

#[test]
fn opt_outs_need_a_reason_and_are_counted() {
    for ok in [
        "fn a() { let n = s.parse::<u32>().unwrap_or(0); // error-ok: empty means zero\n}",
        "fn a() {\n    // error-ok: best effort cleanup of a temp file\n    std::fs::remove_file(p).ok();\n}",
        "fn a() {\n    // error-ok: a long reason that\n    // continues on a second line\n    let n = s\n        .parse::<u32>()\n        .unwrap_or(0);\n}",
    ] {
        let found = findings("crates/a/src/lib.rs", ok);
        assert_eq!(found.len(), 1, "{ok}: {found:?}");
        assert_eq!(found[0].rule, Rule::ErrorOptOut, "{ok}");
    }
    assert_eq!(
        lines("crates/a/src/lib.rs", "fn a() { x().ok(); // error-ok:\n}"),
        [1]
    );
    // A marker inside a string literal is no opt-out.
    assert_eq!(
        lines(
            "crates/a/src/lib.rs",
            "fn a() { let _ = f(\"// error-ok: fake\"); }"
        ),
        [1]
    );
}

/// The gaps the B3 re-review left open (round 1 minors 1–4).
#[test]
fn closes_the_b3_follow_up_gaps() {
    rejects(&[
        // A binding discarded through parentheses or a block.
        "fn a() { let r = f(); let _x = (r); }",
        "fn a() { let r = f(); let _x = { r }; }",
        "fn a() { let r = f(); let _ = { let n = 1; (r) }; }",
        "fn a() { match x() { Ok(v) => v, Err(e) => { let _x = (e); 0 } } }",
        // An `if let Err(…)` body that does nothing.
        "fn a() { if let Err(_e) = f() { () } }",
        "fn a() { if let Err(_e) = f() { ; } }",
        "fn a() { if let Err(e) = f() { {} (); } }",
        // An imported tuple struct is a type, even beside an enum glob.
        "use E::*;\nuse crate::x::Wrapper;\nfn a() { match x() { Ok(v) => v, Err(Wrapper(_)) => 0 } }",
        "use E::*;\nuse crate::x::{Other, Wrapper as W};\nfn a() { match x() { Ok(v) => v, Err(W(_)) => 0 } }",
        // Undecidable (a glob of an enum and one of a module): read as a type.
        "use E::*;\nuse super::*;\nfn a() { match x() { Ok(v) => v, Err(Wrapper(_)) => 0 } }",
        // The qualified-self form of `str::parse`.
        "fn a() { let n = <str>::parse::<u8>(s).unwrap_or(0); }",
        "fn a() { let n = <&str>::parse::<u8>(s).unwrap_or_default(); }",
    ]);
    accepts(&[
        "fn a() { let _x = (5); let _y = { CONFIG }; }",
        "fn a() { if let Err(e) = f() { (); report(e) } }",
        // An enum glob alone still vouches for a bare variant.
        "use E::*;\nfn a() { match x() { Ok(v) => v, Err(Io(_)) => fb(), Err(e) => g(e) } }",
        // A variant imported by name beside a module glob is a variant.
        "use E::Io;\nuse super::*;\nfn a() { match x() { Ok(v) => v, Err(Io(_)) => fb(), Err(e) => g(e) } }",
        "fn a() { let v = <T>::parse(s).map_or(0, f); }",
    ]);
    let ambiguous =
        "use E::*;\nuse super::*;\nfn a() { match x() { Ok(v) => v, Err(Wrapper(_)) => 0 } }";
    let found = findings("crates/a/src/lib.rs", ambiguous);
    assert!(
        found.iter().any(|f| f.message.contains("cannot tell")
            && f.message.contains("whether `Wrapper` is a variant")
            && f.message.contains("(`E::Wrapper(_)`)")
            && !f.message.contains("Name")),
        "the message says why and names the identifier: {found:?}"
    );
}
