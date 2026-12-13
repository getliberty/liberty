//! The memory of the host the server runs on, read once at start (SEC-4):
//! every memory budget no flag sets is a share of it
//! (`liberty_core::MemoryPlan`, `config/memory.rs`).
//!
//! Physical RAM comes from `sysinfo` (Linux, macOS, Windows, the BSDs).
//! On Linux it is lowered to the lowest memory limit on this process's own
//! cgroup and its ancestors (found through `/proc/self/cgroup`: cgroup v2
//! `memory.max`, cgroup v1 `memory.limit_in_bytes`). That walk stays ours:
//! `sysinfo::System::cgroup_limits` reads only the files at the cgroup
//! mount's root (right inside a container with its own cgroup namespace,
//! wrong for a systemd service or a nested cgroup, whose limit sits on
//! its own directory or an ancestor), and it reports an unreadable file as
//! no limit. When neither RAM nor a limit is known, the memory is
//! [`HostMemory::Unknown`] and the plan assumes a small host
//! (`liberty_core::MemoryPlan::UNKNOWN_HOST_BYTES`). A cgroup file that exists but cannot
//! be read or parsed is logged with its path and reason ([`Unreadable`]);
//! the budget then falls back as if it were missing, which is always the
//! safer side.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use sysinfo::{MemoryRefreshKind, System};

/// Where this process's cgroups are listed.
const PROC_SELF_CGROUP: &str = "/proc/self/cgroup";
/// The cgroup v2 mount; v1's memory controller is under `memory/`.
const CGROUP_ROOT: &str = "/sys/fs/cgroup";

/// How much memory the host gives this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostMemory {
    /// The lowest cgroup memory limit, in bytes: below physical RAM.
    Container(u64),
    /// Physical RAM, in bytes: no lower cgroup limit.
    Physical(u64),
    /// Not readable here (`sysinfo` knows no RAM on this system, and no
    /// cgroup limit applies).
    Unknown,
}

/// Why a memory file that exists gave no number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Unreadable {
    /// Reading it failed.
    Io(ErrorKind),
    /// Its text is not what the kernel writes there.
    Unparsable(String),
}

/// One cgroup's memory limit file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LimitFile {
    path: PathBuf,
    /// cgroup v2 writes `max` for no limit; v1 a huge number.
    version: CgroupVersion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CgroupVersion {
    V1,
    V2,
}

impl HostMemory {
    /// Reads the host's memory: physical RAM from `sysinfo`, cgroup limits
    /// from `/proc` and `/sys`.
    pub(crate) fn detect() -> Self {
        // No `/proc/self/cgroup` (not Linux): no cgroup files to read.
        let files = match read(Path::new(PROC_SELF_CGROUP)) {
            Some(text) => limit_files(&text, Path::new(CGROUP_ROOT)),
            None => Vec::new(),
        };
        let cgroup = files
            .iter()
            .filter_map(|file| {
                let text = read(&file.path)?;
                parse_logged(&file.path, cgroup_limit(&text, file.version))
            })
            .min();
        Self::from_limits(cgroup, physical_memory())
    }

    /// The memory a cgroup limit (the lowest found) and physical RAM give.
    fn from_limits(cgroup: Option<u64>, physical: Option<u64>) -> Self {
        match (cgroup, physical) {
            (Some(limit), Some(physical)) if limit < physical => Self::Container(limit),
            (_, Some(physical)) => Self::Physical(physical),
            (Some(limit), None) => Self::Container(limit),
            (None, None) => Self::Unknown,
        }
    }

    /// The bytes, when known.
    pub(crate) fn bytes(self) -> Option<u64> {
        match self {
            Self::Container(bytes) | Self::Physical(bytes) => Some(bytes),
            Self::Unknown => None,
        }
    }
}

/// The text of `path`; `None` when it does not exist (not Linux, no
/// cgroup), or when it cannot be read, which is logged.
fn read(path: &Path) -> Option<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => {
            log(path, &Unreadable::Io(error.kind()));
            None
        }
    }
}

/// The number `parsed` holds; an unparsable file is logged.
fn parse_logged(path: &Path, parsed: Result<Option<u64>, Unreadable>) -> Option<u64> {
    parsed.unwrap_or_else(|unreadable| {
        log(path, &unreadable);
        None
    })
}

fn log(path: &Path, unreadable: &Unreadable) {
    tracing::warn!(
        path = %path.display(),
        reason = ?unreadable,
        "cannot read the host's memory there; the memory plan ignores it"
    );
}

/// The memory limit files of this process's cgroups and every ancestor,
/// from the `/proc/self/cgroup` text: the v2 entry (`0::/a/b`) and the v1
/// memory controller (`4:memory:/a/b`), each from its own directory up to
/// the hierarchy's root.
fn limit_files(proc_self_cgroup: &str, root: &Path) -> Vec<LimitFile> {
    let mut files = Vec::new();
    for line in proc_self_cgroup.lines() {
        let mut fields = line.splitn(3, ':');
        let (Some(_id), Some(controllers), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let (base, file, version) = if controllers.is_empty() {
            (root.to_path_buf(), "memory.max", CgroupVersion::V2)
        } else if controllers.split(',').any(|c| c == "memory") {
            (
                root.join("memory"),
                "memory.limit_in_bytes",
                CgroupVersion::V1,
            )
        } else {
            continue;
        };
        let mut dir = base.join(path.trim_start_matches('/'));
        loop {
            files.push(LimitFile {
                path: dir.join(file),
                version,
            });
            if dir == base || !dir.pop() {
                break;
            }
        }
    }
    files
}

/// A cgroup memory limit in bytes; `None` for no limit (`max`).
fn cgroup_limit(text: &str, version: CgroupVersion) -> Result<Option<u64>, Unreadable> {
    let text = text.trim();
    if version == CgroupVersion::V2 && text == "max" {
        return Ok(None);
    }
    text.parse()
        .map(Some)
        .map_err(|error| Unreadable::Unparsable(format!("{text:?}: {error}")))
}

/// Physical RAM in bytes, from `sysinfo`; `None` where it reports none
/// (`0`: an unsupported system).
fn physical_memory() -> Option<u64> {
    let mut system = System::new();
    system.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
    Some(system.total_memory()).filter(|&bytes| bytes > 0)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        CgroupVersion, HostMemory, LimitFile, Unreadable, cgroup_limit, limit_files,
        physical_memory,
    };

    #[test]
    fn a_container_limit_below_ram_wins() {
        assert_eq!(
            HostMemory::from_limits(Some(2 << 30), Some(16 << 30)),
            HostMemory::Container(2 << 30)
        );
        assert_eq!(
            HostMemory::from_limits(Some(32 << 30), Some(16 << 30)),
            HostMemory::Physical(16 << 30)
        );
        assert_eq!(HostMemory::from_limits(None, None), HostMemory::Unknown);
        assert_eq!(HostMemory::Unknown.bytes(), None);
    }

    #[test]
    fn the_own_cgroup_and_its_ancestors_are_read() {
        let files = limit_files("0::/system.slice/liberty.service\n", Path::new("/cg"));
        let paths: Vec<_> = files
            .iter()
            .map(|f| f.path.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            paths,
            [
                "/cg/system.slice/liberty.service/memory.max",
                "/cg/system.slice/memory.max",
                "/cg/memory.max",
            ]
        );
        let v1 = limit_files("5:cpu:/x\n4:memory:/docker/abc\n", Path::new("/cg"));
        assert_eq!(
            v1.first(),
            Some(&LimitFile {
                path: "/cg/memory/docker/abc/memory.limit_in_bytes".into(),
                version: CgroupVersion::V1,
            })
        );
        assert_eq!(v1.len(), 3);
    }

    /// Every system the server is built for (Linux, macOS, Windows) knows
    /// its RAM: the budgets are shares of it, not of the assumed host.
    #[test]
    fn physical_ram_is_known_here() {
        assert!(physical_memory().is_some_and(|bytes| bytes >= 64 << 20));
    }

    #[test]
    fn limits_parse_or_say_why_not() {
        assert_eq!(
            cgroup_limit("2147483648\n", CgroupVersion::V2),
            Ok(Some(2 << 30))
        );
        assert_eq!(cgroup_limit("max\n", CgroupVersion::V2), Ok(None));
        assert!(matches!(
            cgroup_limit("lots", CgroupVersion::V1),
            Err(Unreadable::Unparsable(_))
        ));
    }
}
