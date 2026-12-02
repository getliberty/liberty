//! The fixture's patches as `liberty_value` operations, and the check that
//! applying them gives what `serde_json` gives. Shared by the bench and the
//! allocation budget test (`budget.rs`).

use liberty_value::Value;

use crate::apply;
use crate::fixture::{Op, Workload};

/// The workload's patches converted to `liberty_value::Value`.
pub(crate) struct Ops {
    pub(crate) one: Vec<Op<Value>>,
    pub(crate) many: Vec<Op<Value>>,
}

impl Ops {
    pub(crate) fn of(w: &Workload) -> Self {
        let convert = |ops: &[Op<serde_json::Value>]| -> Vec<Op<Value>> {
            ops.iter()
                .map(|op| {
                    op.try_map(|v| Value::try_from(v))
                        .expect("fixture values convert")
                })
                .collect()
        };
        Self {
            one: convert(&w.one),
            many: convert(&w.many),
        }
    }

    pub(crate) fn assert_parity(&self, w: &Workload) {
        let doc: Value = w.text.parse().expect("fixture parses");
        assert_eq!(doc.to_json_string(), w.text, "{}: write_json", w.name);
        assert_eq!(
            doc.to_json_string_without_nul().as_deref(),
            Ok(w.text.as_str()),
            "{}: checked writer",
            w.name
        );
        for (ours, theirs) in [(&self.one, &w.one), (&self.many, &w.many)] {
            let mut next = doc.clone();
            apply::value(&mut next, ours);
            let mut expected = w.json.clone();
            apply::json(&mut expected, theirs);
            let expected = Value::try_from(&expected).expect("converts");
            assert!(next.same_as(&expected), "{}: patch result", w.name);
            assert_eq!(doc.to_json_string(), w.text, "{}: original kept", w.name);
        }
    }
}
