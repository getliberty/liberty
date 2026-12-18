//! `error-swallow` in the JavaScript glue below `xtask/` (the model's
//! [`Model::js`]): an empty `catch` and `.catch(() => {})` (or one that
//! returns `undefined`/`null`). Judged on the text without whitespace.

use crate::tidy::model::{Model, TextFile};
use crate::tidy::rules::TidyRule;
use crate::tidy::{Finding, Rule};

/// `error-swallow` (JavaScript glue).
pub(crate) struct JsCatch;

impl TidyRule for JsCatch {
    fn id(&self) -> &'static str {
        "js-catch"
    }

    fn description(&self) -> &'static str {
        "no empty `catch` in the JavaScript glue below xtask/ (reported as error-swallow)"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let mut findings = Vec::new();
        for file in &model.js {
            js_findings(file, &mut findings);
        }
        Ok(findings)
    }
}

/// `text` without whitespace, and the line of each byte.
fn compact(text: &str) -> (String, Vec<u32>) {
    let mut code = String::new();
    let mut lines = Vec::new();
    for (number, line) in (1..).zip(text.lines()) {
        for c in line.chars().filter(|c| !c.is_whitespace()) {
            code.push(c);
            lines.extend(std::iter::repeat_n(number, c.len_utf8()));
        }
    }
    (code, lines)
}

fn js_findings(file: &TextFile, findings: &mut Vec<Finding>) {
    let (code, lines) = compact(&file.text);
    let swallowing = [
        "catch{}",
        "catch(()=>{})",
        "catch(()=>undefined)",
        "catch(()=>null)",
    ];
    for (at, _) in code.match_indices("catch") {
        let rest = &code[at + "catch".len()..];
        let after_binding = rest
            .strip_prefix('(')
            .filter(|_| !rest.starts_with("(()"))
            .and_then(|r| r.split_once(')'))
            .map_or(rest, |(_, r)| r);
        let empty =
            after_binding.starts_with("{}") || swallowing.iter().any(|s| code[at..].starts_with(s));
        if empty {
            findings.push(
                Finding::error(
                    &file.path,
                    Rule::ErrorSwallow,
                    "an empty JavaScript `catch` swallows the error; handle, rethrow or report it",
                )
                .at_line(lines[at]),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::JsCatch;
    use crate::tidy::rules::fixture::lines;

    #[test]
    fn rejects_empty_javascript_catch_in_xtask_glue() {
        for bad in [
            "try { f() } catch {}",
            "try { f() } catch (_) { }",
            "p.catch(() => {});",
        ] {
            assert_eq!(
                lines(&JsCatch, "xtask/src/glue/preload.mjs", bad),
                [1],
                "{bad}"
            );
        }
        let fine = "try { f() } catch (e) { log(e); throw e }";
        assert_eq!(
            lines(&JsCatch, "xtask/src/glue/preload.mjs", fine),
            Vec::<u32>::new()
        );
        assert_eq!(
            lines(&JsCatch, "xtask/tests/fixtures/x.mjs", "try {} catch {}"),
            Vec::<u32>::new()
        );
    }
}
