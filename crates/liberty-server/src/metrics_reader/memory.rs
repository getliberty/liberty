//! Native memory diagnostics for one cached host sample. Missing counters
//! stay absent, independently of other readings. No subprocesses or polling.

use liberty_manage::instance::HostMetrics;

pub(super) fn sample(sys: &sysinfo::System, host: &mut HostMetrics) {
    if sysinfo::IS_SUPPORTED_SYSTEM {
        host.swap_used_bytes = Some(sys.used_swap());
        host.swap_total_bytes = Some(sys.total_swap());
    }
    #[cfg(target_os = "macos")]
    mac::sample(host);
    #[cfg(target_os = "linux")]
    {
        host.stall_percent = optional("memory PSI", linux_stall());
    }
}

/// An unavailable optional signal must not suppress the rest of the snapshot.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn optional<T>(signal: &str, result: anyhow::Result<T>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            tracing::debug!(signal, %error, "optional host memory counter unavailable");
            None
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use liberty_manage::instance::{HostMetrics, MemoryPressure};
    use sysctl::{Ctl, CtlValue, Sysctl};

    use super::optional;

    fn counter(name: &str) -> anyhow::Result<u64> {
        let signed = match Ctl::new(name)?.value()? {
            CtlValue::Int(level) => i64::from(level),
            CtlValue::S64(bytes) => bytes,
            other => anyhow::bail!("unexpected kernel counter type {other:?}"),
        };
        Ok(signed.try_into()?)
    }

    // XNU exports NOTE_MEMORYSTATUS_PRESSURE_* from bsd/sys/event_private.h.
    fn pressure(level: u64) -> anyhow::Result<MemoryPressure> {
        match level {
            1 => Ok(MemoryPressure::Normal),
            2 => Ok(MemoryPressure::Warning),
            4 => Ok(MemoryPressure::Critical),
            other => anyhow::bail!("unknown macOS pressure level {other}"),
        }
    }

    pub(super) fn sample(host: &mut HostMetrics) {
        let name = "kern.memorystatus_vm_pressure_level";
        host.pressure = optional(name, counter(name).and_then(pressure));
        let compressed = "vm.compressor_bytes_used";
        host.compressed_bytes = optional(compressed, counter(compressed));
    }

    #[test]
    fn native_levels_are_not_ordinal() {
        assert_eq!(pressure(1).unwrap(), MemoryPressure::Normal);
        assert_eq!(pressure(2).unwrap(), MemoryPressure::Warning);
        assert_eq!(pressure(4).unwrap(), MemoryPressure::Critical);
        assert!(pressure(3).is_err());
    }
}

#[cfg(target_os = "linux")]
fn linux_stall() -> anyhow::Result<f64> {
    let source = std::fs::read_to_string("/proc/pressure/memory")?;
    stall_percent(&source)
}

/// Linux PSI reports percentages directly. "some" measures time with at
/// least one stalled task, while "full" would require every task to stall.
#[cfg(target_os = "linux")]
fn stall_percent(source: &str) -> anyhow::Result<f64> {
    let value = source.lines().find_map(|line| {
        let mut fields = line.split_ascii_whitespace();
        if fields.next()? != "some" {
            return None;
        }
        fields.find_map(|field| field.strip_prefix("avg10="))
    });
    let percent = value
        .ok_or_else(|| anyhow::anyhow!("missing some avg10"))?
        .parse::<f64>()?;
    anyhow::ensure!(
        (0.0..=100.0).contains(&percent),
        "invalid memory PSI {percent}"
    );
    Ok(percent)
}

#[test]
#[cfg(target_os = "linux")]
fn distinguishes_stalls_from_missing_or_invalid_pressure() {
    let input = "full avg10=1.5\nsome avg60=4 avg10=2.75 total=9876";
    assert!((stall_percent(input).unwrap() - 2.75).abs() < f64::EPSILON);
    for invalid in [
        "full avg10=0",
        "some avg10=NaN",
        "some avg10=101",
        "some avg10=?",
    ] {
        assert!(stall_percent(invalid).is_err());
    }
}
