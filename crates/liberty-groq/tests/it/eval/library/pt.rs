//! `pt::` and global `pt` functions.

use serde_json::json;

use crate::harness::check;

#[test]
fn pt_text_joins_blocks() {
    check(&[
        (
            "pt::text({'_type': 'block', 'children': [{'_type': 'span', 'text': 'Hello'}]})",
            json!("Hello"),
        ),
        (
            "pt::text([{'_type': 'b', 'children': [{'_type': 'span', 'text': 'a'}]}, \
             {'_type': 'image'}, [{'_type': 'b', 'children': [{'_type': 'span', 'text': 'b'}]}]])",
            json!("a\n\nb"),
        ),
        (
            "pt::text({'_type': 'x', 'children': [{'_type': 'span', 'text': 'x'}, \
             {'_type': 'link', 'text': 'no'}, {'_type': 'span'}, {'_type': 'span', 'text': 'y'}]})",
            json!("xy"),
        ),
        ("pt::text({'_type': 'b', 'children': []})", json!("")),
        ("pt::text([{'_type': 'image'}])", json!(null)),
        ("pt::text([])", json!(null)),
        ("pt::text({'children': []})", json!(null)),
        ("pt::text({'_type': 'block'})", json!(null)),
        ("pt::text('text')", json!(null)),
        ("pt::text(null)", json!(null)),
        ("pt::text(1)", json!(null)),
    ]);
}

#[test]
fn global_pt_accepts_blocks_only() {
    let block = json!({"_type": "block", "children": [{"_type": "span", "text": "a"}]});
    check(&[
        (
            "pt({'_type': 'block', 'children': [{'_type': 'span', 'text': 'a'}]})",
            block.clone(),
        ),
        (
            "pt([{'_type': 'block', 'children': [{'_type': 'span', 'text': 'a'}]}])",
            json!([block]),
        ),
        ("pt([])", json!([])),
        (
            "pt([{'_type': 'block', 'children': []}, {'_type': 'image'}])",
            json!(null),
        ),
        ("pt([{'_type': 'block', 'children': []}, 1])", json!(null)),
        ("pt({'_type': 'block'})", json!(null)),
        ("pt({'children': []})", json!(null)),
        ("pt('a')", json!(null)),
        ("pt(null)", json!(null)),
    ]);
}
