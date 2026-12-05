//! The crate's own manifest keeps the promises its header makes: it is
//! marked I/O-free (so tidy `io-free-crate` rejects tokio, sqlx,
//! `object_store` and the rest, directly or through a member) and names
//! the reference it ports (so its benches compare against it).

const MANIFEST: &str = include_str!("../../../Cargo.toml");

fn liberty_metadata() -> toml::Table {
    let manifest: toml::Table = MANIFEST.parse().unwrap();
    manifest["package"]["metadata"]["liberty"]
        .as_table()
        .unwrap()
        .clone()
}

#[test]
fn image_crate_is_io_free() {
    let metadata = liberty_metadata();
    assert_eq!(metadata["io-free"].as_bool(), Some(true));
    assert_eq!(metadata["port-of"].as_str(), Some("Sanity image CDN"));
}
