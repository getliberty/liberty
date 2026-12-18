//! An archive a CLI run kept (`Cli::keeps`): extracted with `tar` into a
//! scratch directory, its one top directory dropped, its top-level text
//! files (`data.ndjson`, `assets.json`) scrubbed of secrets and other users'
//! ids and their padding written as a digest, and of nothing else
//! (revisions, timestamps and key order are the subject), every file and
//! path then checked for a leak, and staged; [`Publication`] moves it whole into
//! its fixture directory, replacing the last recording.

use anyhow::Context as _;
use camino::{Utf8Component, Utf8Path, Utf8PathBuf};

use crate::oracle::fixture::{ArchiveOutcome, Kept, KeptFile};
use crate::oracle::normalize::Normalizer;
use crate::process;

/// One file of an extracted archive: its path below the archive's top
/// directory, and its bytes.
pub(super) type ArchiveFile = (String, Vec<u8>);

/// Stages `archive` in `staging`/`into`, extracting it in `scratch`.
pub(super) fn keep(
    normalizer: &Normalizer,
    archive: &Utf8Path,
    scratch: &Utf8Path,
    (staging, into): (&Utf8Path, &str),
) -> anyhow::Result<Kept> {
    validate_dir(into)?;
    crate::fs::reset_dir(scratch)?;
    process::run_quiet(process::tool("tar").args([
        "-xzf",
        archive.as_str(),
        "-C",
        scratch.as_str(),
    ]))
    .with_context(|| format!("extracting {archive}"))?;
    let mut found = Vec::new();
    collect(scratch, scratch, &mut found)?;
    let (root, files) = drop_top_directory(found);
    let files = kept_files(normalizer, files)?;
    let target = staging.join(into);
    crate::fs::reset_dir(&target)?;
    for (path, bytes) in &files {
        let file = target.join(path);
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("creating {parent}"))?;
        }
        crate::fs::replace_file(&file, bytes)?;
    }
    Ok(Kept {
        dir: into.to_owned(),
        root: root.map(|root| normalizer.scrub(&root)),
        files: files
            .iter()
            .map(|(path, bytes)| KeptFile {
                path: path.clone(),
                bytes: bytes.len(),
            })
            .collect(),
    })
}

/// A skipped or failed run also replaces a directory, without visiting [`keep`].
fn validate_dir(into: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !into.is_empty()
            && Utf8Path::new(into)
                .components()
                .all(|part| matches!(part, Utf8Component::Normal(_))),
        "the kept directory {into:?} is not a plain relative path"
    );
    Ok(())
}

/// Keep the previous archives on the fixture filesystem until the
/// manifest commits. If rollback fails, leave the backup for recovery.
pub(super) fn publish<'a>(
    staging: &Utf8Path,
    manifest: &Utf8Path,
    archives: impl IntoIterator<Item = &'a ArchiveOutcome>,
    contents: &[u8],
) -> anyhow::Result<()> {
    let fixtures = manifest.parent().context("missing fixture directory")?;
    let backup = fixtures.join(format!(".previous-{:016x}", rand::random::<u64>()));
    std::fs::create_dir(&backup).with_context(|| format!("creating {backup}"))?;
    let mut publication = Publication::default();
    let result = archives
        .into_iter()
        .try_for_each(|archive| {
            let (dir, staged) = match archive {
                ArchiveOutcome::Kept(kept) => (&kept.dir, Some(staging.join(&kept.dir))),
                ArchiveOutcome::Missing { dir } | ArchiveOutcome::NotRun { dir } => (dir, None),
            };
            publication.replace(fixtures, &backup, dir, staged)
        })
        .and_then(|()| crate::fs::replace_file(manifest, contents));
    if result.is_err()
        && let Err(error) = publication.rollback()
    {
        return result.context(format!("rollback failed: {error:#}; recover from {backup}"));
    }
    let remove_backup =
        std::fs::remove_dir_all(&backup).with_context(|| format!("removing {backup}"));
    crate::cleanup::finish(result, remove_backup, format_args!("removing {backup}"))
}

/// Journal of successful renames for one probe. Until its manifest has
/// been replaced, each move can be undone in reverse order.
#[derive(Default)]
struct Publication {
    moves: Vec<(Utf8PathBuf, Utf8PathBuf)>,
}

impl Publication {
    fn replace(
        &mut self,
        fixtures: &Utf8Path,
        backup: &Utf8Path,
        dir: &str,
        staged: Option<Utf8PathBuf>,
    ) -> anyhow::Result<()> {
        validate_dir(dir)?;
        let target = fixtures.join(dir);
        if target
            .try_exists()
            .with_context(|| format!("checking {target}"))?
        {
            anyhow::ensure!(target.is_dir(), "{target} is not an archive directory");
            self.move_dir(target.clone(), backup.join(dir))?;
        }
        if let Some(source) = staged {
            self.move_dir(source, target)?;
        }
        Ok(())
    }

    fn move_dir(&mut self, from: Utf8PathBuf, to: Utf8PathBuf) -> anyhow::Result<()> {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("creating {parent}"))?;
        }
        rename(&from, &to)?;
        self.moves.push((from, to));
        Ok(())
    }

    fn rollback(self) -> anyhow::Result<()> {
        let failures: Vec<_> = self
            .moves
            .into_iter()
            .rev()
            .filter_map(|(from, to)| rename(&to, &from).err())
            .map(|error| format!("{error:#}"))
            .collect();
        anyhow::ensure!(failures.is_empty(), "{}", failures.join(", "));
        Ok(())
    }
}

fn rename(from: &Utf8Path, to: &Utf8Path) -> anyhow::Result<()> {
    std::fs::rename(from, to).with_context(|| format!("moving {from} to {to}"))
}

/// The files to keep, in path order: top-level text scrubbed, then every
/// path and every file's bytes refused when a secret is still in them. A
/// non-text file (an asset) is kept byte for byte or not at all.
pub(super) fn kept_files(
    normalizer: &Normalizer,
    files: Vec<ArchiveFile>,
) -> anyhow::Result<Vec<ArchiveFile>> {
    let mut kept = files
        .into_iter()
        .map(|(path, bytes)| {
            let path = normalizer.scrub(&path);
            let bytes = if is_text(&path) {
                let text = String::from_utf8(bytes)
                    .with_context(|| format!("{path} of the archive is not UTF-8"))?;
                Normalizer::digest_long_strings(&normalizer.scrub(&text))
                    .with_context(|| format!("{path} of the archive"))?
                    .into_bytes()
            } else {
                bytes
            };
            normalizer
                .refuse_leaks(&path)
                .and_then(|()| normalizer.refuse_leaks_in(&bytes))
                .with_context(|| format!("{path} of the archive"))?;
            Ok((path, bytes))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    kept.sort_by(|(a, _), (b, _)| a.cmp(b));
    Ok(kept)
}

/// A top-level JSON or NDJSON file: the documents and the asset map. Asset
/// files are bytes whose hash is their id, never rewritten: a text file
/// deeper in the archive is an asset, so a secret in one is refused, never
/// scrubbed.
fn is_text(path: &str) -> bool {
    !path.contains('/')
        && Utf8Path::new(path)
            .extension()
            .is_some_and(|extension| matches!(extension, "json" | "ndjson"))
}

/// Every regular file below `dir`, with its path relative to `base`; an
/// error on anything else (a link, a device), which no export holds.
fn collect(base: &Utf8Path, dir: &Utf8Path, found: &mut Vec<ArchiveFile>) -> anyhow::Result<()> {
    for entry in dir
        .read_dir_utf8()
        .with_context(|| format!("listing {dir}"))?
    {
        let entry = entry.with_context(|| format!("reading an entry of {dir}"))?;
        let path: Utf8PathBuf = entry.path().to_owned();
        let kind = entry
            .file_type()
            .with_context(|| format!("reading the type of {path}"))?;
        if kind.is_dir() {
            collect(base, &path, found)?;
        } else if kind.is_file() {
            let relative = path
                .strip_prefix(base)
                .with_context(|| format!("{path} is outside {base}"))?;
            let bytes = std::fs::read(&path).with_context(|| format!("reading {path}"))?;
            found.push((relative.as_str().to_owned(), bytes));
        } else {
            anyhow::bail!("{path} is neither a file nor a directory; an export holds only files");
        }
    }
    Ok(())
}

/// The archive's one top directory, if every file is below it, and the
/// files relative to it; else no top directory and the files as they are.
fn drop_top_directory(files: Vec<ArchiveFile>) -> (Option<String>, Vec<ArchiveFile>) {
    let top = |path: &str| path.split_once('/').map(|(top, _)| top.to_owned());
    let shared = files.first().and_then(|(path, _)| top(path));
    let Some(shared) = shared.filter(|shared| {
        files
            .iter()
            .all(|(path, _)| top(path).as_deref() == Some(shared.as_str()))
    }) else {
        return (None, files);
    };
    let prefix = format!("{shared}/");
    let files = files
        .into_iter()
        .map(|(path, bytes)| (path[prefix.len()..].to_owned(), bytes))
        .collect();
    (Some(shared), files)
}

#[cfg(test)]
mod tests {
    use super::{ArchiveOutcome, Kept, drop_top_directory, kept_files, publish};
    use crate::oracle::normalize::{Normalizer, Secret};
    use camino::Utf8Path;

    const PROJECT: &str = "p1a2b3c4";
    const ORG: &str = "oQwErTy12";
    const TOKEN: &str = "skSECRETTOKEN";

    fn normalizer() -> Normalizer {
        Normalizer::new(vec![
            (Secret::ProjectId, PROJECT.to_owned()),
            (Secret::OrgId, ORG.to_owned()),
            (Secret::Token, TOKEN.to_owned()),
            (Secret::Dataset, "oracle-0f3a9c".to_owned()),
        ])
    }

    /// The documents keep their revisions, timestamps and key order; only
    /// the secrets in them are replaced.
    #[test]
    fn recorded_archive_keeps_everything_but_secrets() {
        let line = format!(
            "{{\"title\":\"t\",\"_id\":\"a\",\"_rev\":\"Tx9aaa\",\"_createdAt\":\"2026-12-12T10:11:12Z\",\
             \"url\":\"https://cdn.sanity.io/images/{PROJECT}/oracle-0f3a9c/x.png\"}}\n"
        );
        let kept = kept_files(
            &normalizer(),
            vec![("data.ndjson".to_owned(), line.into_bytes())],
        )
        .expect("kept");
        assert_eq!(
            String::from_utf8(kept[0].1.clone()).expect("UTF-8"),
            "{\"title\":\"t\",\"_id\":\"a\",\"_rev\":\"Tx9aaa\",\"_createdAt\":\"2026-12-12T10:11:12Z\",\
             \"url\":\"https://cdn.sanity.io/images/<projectId>/<dataset>/x.png\"}\n"
        );
    }

    /// The project id, the organization id or a token anywhere in a file
    /// that cannot be scrubbed (an asset), or in a path, fails the archive.
    #[test]
    fn recorded_archive_holds_no_secret() {
        for (secret, kind) in [
            (PROJECT, "project id"),
            (ORG, "organization id"),
            (TOKEN, "token"),
        ] {
            let mut bytes = vec![0xFF, 0xD8, 0x00];
            bytes.extend(secret.as_bytes());
            let error = kept_files(&normalizer(), vec![("images/a.jpg".to_owned(), bytes)])
                .expect_err("a secret in an asset");
            let text = format!("{error:#}");
            assert!(text.contains(kind) && !text.contains(secret), "{text}");
        }
        let kept = kept_files(
            &normalizer(),
            vec![
                (format!("files/{TOKEN}.txt"), b"x".to_vec()),
                (
                    "assets.json".to_owned(),
                    format!("{{\"o\":\"{ORG}\"}}").into_bytes(),
                ),
            ],
        )
        .expect("a path and a text file are scrubbed");
        let all: Vec<String> = kept
            .iter()
            .map(|(path, bytes)| format!("{path} {}", String::from_utf8_lossy(bytes)))
            .collect();
        assert_eq!(
            all,
            ["assets.json {\"o\":\"<orgId>\"}", "files/<token>.txt x"]
        );
    }

    #[test]
    fn the_one_top_directory_is_dropped() {
        let files = vec![
            ("ds-export/data.ndjson".to_owned(), Vec::new()),
            ("ds-export/images/a.png".to_owned(), Vec::new()),
        ];
        let (root, files) = drop_top_directory(files);
        assert_eq!(root.as_deref(), Some("ds-export"));
        let paths: Vec<&str> = files.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(paths, ["data.ndjson", "images/a.png"]);
        let (root, _) = drop_top_directory(vec![("data.ndjson".to_owned(), Vec::new())]);
        assert_eq!(root, None);
    }

    fn export() -> ArchiveOutcome {
        ArchiveOutcome::Kept(Kept {
            dir: "export".into(),
            root: None,
            files: Vec::new(),
        })
    }

    #[test]
    fn failed_manifest_write_restores_all_archives_and_leaves_the_new_ones_staged() {
        let temp = tempfile::tempdir().expect("fixture root");
        let root = Utf8Path::from_path(temp.path()).expect("UTF-8");
        let staging = root.join("staging");
        let manifest = root.join("probe.json");
        std::fs::create_dir(&manifest).expect("block manifest replacement");
        for (dir, data) in [
            (root.join("export"), "previous"),
            (root.join("round-trip"), "old import"),
            (staging.join("export"), "current"),
        ] {
            std::fs::create_dir_all(&dir).expect("archive");
            std::fs::write(dir.join("data.ndjson"), data).expect("data");
        }
        let archives = [
            export(),
            ArchiveOutcome::NotRun {
                dir: "round-trip".into(),
            },
        ];
        let record = || publish(&staging, &manifest, &archives, b"new");
        let error = record().expect_err("manifest is blocked");
        assert!(
            format!("{error:#}").contains(manifest.as_str()),
            "{error:#}"
        );
        let data = root.join("export/data.ndjson");
        let skipped = root.join("round-trip/data.ndjson");
        assert_eq!(std::fs::read(&data).expect("restored archive"), b"previous");
        assert_eq!(
            std::fs::read(&skipped).expect("restored import"),
            b"old import"
        );

        std::fs::remove_dir(&manifest).expect("unblock manifest");
        record().expect("retry");
        assert_eq!(std::fs::read(data).expect("new archive"), b"current");
        assert!(!skipped.exists());
        assert_eq!(std::fs::read(manifest).expect("manifest"), b"new");
    }

    #[test]
    fn a_missing_staged_archive_preserves_the_previous_recording() {
        let temp = tempfile::tempdir().expect("fixture root");
        let root = Utf8Path::from_path(temp.path()).expect("UTF-8");
        let staging = root.join("staging");
        let manifest = root.join("probe.json");
        std::fs::create_dir_all(staging.join("export")).expect("staged export");
        publish(&staging, &manifest, &[export()], b"first").expect("first recording");
        // The first publish consumed the staged archive.
        let error = publish(&staging, &manifest, &[export()], b"second")
            .expect_err("missing staged archive");
        assert!(format!("{error:#}").contains("export"), "{error:#}");
        assert_eq!(std::fs::read(manifest).expect("manifest"), b"first");
        assert!(root.join("export").is_dir());
    }
}
