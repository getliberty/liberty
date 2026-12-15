//! A key provider as `liberty serve` reads one ([`key_provider`]): a key
//! file of one key, mode 0600, removed once read (the provider holds its
//! keys in memory).

use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;

use liberty_manage::secrets::{KeyProvider, LocalKeyFile};

/// One key-encryption key: 32 bytes of `0x42`, base64.
const KEY: &str = "QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI=";

/// A key provider over a fresh key file.
pub fn key_provider() -> Arc<dyn KeyProvider> {
    let path = std::env::temp_dir().join(format!("liberty-keys-{}", uuid::Uuid::now_v7()));
    std::fs::write(&path, format!("k1 {KEY}\n")).expect("write the key file");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .expect("make the key file private");
    let keys = LocalKeyFile::open(&path);
    std::fs::remove_file(&path).expect("remove the key file");
    Arc::new(keys.expect("open the key file"))
}
