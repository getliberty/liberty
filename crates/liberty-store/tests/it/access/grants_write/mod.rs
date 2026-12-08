//! Store-level write-grant enforcement tests covering release publish,
//! locked-limit release commits, document actions (optimistic & locked),
//! variant actions, same-transaction selection overlays, and `system.group`
//! write protection (M5 Task G2b; human review: auth).

mod paths;
mod release;
