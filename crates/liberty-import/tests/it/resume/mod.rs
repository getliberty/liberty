//! A killed import resumes to the same dataset an uninterrupted one writes
//! (plan M6-I1; review focus "exactly-once resume": `killed`); a resume
//! with other document-reshaping options is refused up front, and the
//! printed next steps work when followed (review I4: `options`).

mod fixtures;
mod killed;
mod options;
mod rehash;
