//! Studio-shaped query texts, compiled and evaluated by the `compile`
//! group and compiled through the cache by `query_cache`.

/// Representative Studio query texts (written here, not copied from a
/// suite), each run with `$type = "post"`, `$t0 = "groq*"`: a document
/// list page, a global search with scoring over several fields, and a
/// reference input's search (audit row `groq/compile-per-request`).
pub(crate) const STUDIO: [(&str, &str); 3] = [
    (
        "studio_list",
        r#"*[_type == $type && !(_id in path("drafts.**"))] | order(_updatedAt desc) [0...50] {_id, _type, _updatedAt, title, "slug": slug.current, "author": author->name}"#,
    ),
    (
        "studio_search",
        r#"*[_type in ["post", "author", "category"] && !(_id in path("versions.**")) && (title match $t0 || name match $t0 || slug.current match $t0 || pt::text(body) match $t0)] | score(boost(title match $t0, 10), boost(name match $t0, 10), boost(slug.current match $t0, 5), pt::text(body) match $t0) | order(_score desc) [0...50] {_type, _id, _score, "w0": title, "w1": name, "w2": slug.current, "w3": pt::text(body)}"#,
    ),
    (
        "studio_reference_search",
        r#"*[_type == $type && !(_id in path("drafts.**")) && (title match $t0 || slug.current match $t0) && !(_id in $exclude)] | order(_score desc, _updatedAt desc) [0...50] {_id, _type, _updatedAt, title, "author": author->{_id, name}, "categories": categories[]->title}"#,
    ),
];
