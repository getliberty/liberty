use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use super::clock::thread_cpu;
use super::{Finished, Jobs, run_cases};
use crate::report::CaseBudget;

fn jobs(n: usize) -> Jobs {
    Jobs::new(NonZeroUsize::new(n).unwrap())
}

const GENEROUS: CaseBudget = CaseBudget::new(Duration::from_secs(30), Duration::from_secs(300));

fn values<T: Clone>(finished: &[Finished<T>]) -> Vec<Option<T>> {
    finished
        .iter()
        .map(|f| match f {
            Finished::Done { value, .. } => Some(value.clone()),
            Finished::OverCpu { .. } | Finished::Hung { .. } | Finished::Failed { .. } => None,
        })
        .collect()
}

/// Keeps this thread busy until it has spent `cpu` of its own CPU time
/// (the clock the pool judges by), however long that takes on a loaded
/// machine. Wall time would give a loaded thread less CPU than asked for.
fn burn(cpu: Duration) -> u64 {
    let started = thread_cpu().unwrap();
    let mut n: u64 = 0;
    while thread_cpu().unwrap().saturating_sub(started) < cpu {
        for _ in 0..1_000 {
            n = std::hint::black_box(n.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1));
        }
    }
    n
}

/// `burn` spends its CPU time whatever the load: four busy threads per core
/// each get a quarter of a core, and each still burns all it was asked for.
#[test]
fn burn_spends_its_cpu_time_however_loaded_the_machine_is() {
    let threads = 4 * std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let spent: Vec<Duration> = (0..threads)
        .map(|_| {
            std::thread::spawn(|| {
                let before = thread_cpu().unwrap();
                burn(Duration::from_millis(50));
                thread_cpu().unwrap().saturating_sub(before)
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    assert!(
        spent.iter().all(|cpu| *cpu >= Duration::from_millis(50)),
        "{spent:?}"
    );
}

#[test]
fn results_keep_the_input_order_whatever_order_cases_finish_in() {
    // Earlier cases sleep longer, so they finish last.
    let cases: Vec<u64> = (0..16).collect();
    let finished = run_cases(
        cases,
        |&n| {
            std::thread::sleep(Duration::from_millis(5 * (16 - n)));
            n * 10
        },
        jobs(4),
        GENEROUS,
    )
    .unwrap();
    let expected: Vec<Option<u64>> = (0..16).map(|n| Some(n * 10)).collect();
    assert_eq!(values(&finished), expected);
}

#[test]
fn no_more_cases_run_at_once_than_jobs() {
    let running = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let (r, p) = (Arc::clone(&running), Arc::clone(&peak));
    let finished = run_cases(
        (0..24).collect::<Vec<u32>>(),
        move |_| {
            let now = r.fetch_add(1, Ordering::SeqCst) + 1;
            p.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(5));
            r.fetch_sub(1, Ordering::SeqCst);
        },
        jobs(3),
        GENEROUS,
    )
    .unwrap();
    assert_eq!(finished.len(), 24);
    assert!(peak.load(Ordering::SeqCst) <= 3, "peak {peak:?}");
}

#[test]
fn a_case_is_judged_on_its_cpu_time_not_on_wall_time() {
    // Sleeping uses wall time but no CPU: under the CPU budget whatever the
    // load. Busy work over the CPU budget fails however fast the machine is.
    let budget = CaseBudget::new(Duration::from_millis(100), Duration::from_secs(60));
    let finished = run_cases(
        vec!["sleeps", "burns"],
        |&case| {
            if case == "sleeps" {
                std::thread::sleep(Duration::from_millis(400));
            } else {
                burn(Duration::from_millis(400));
            }
            case.len()
        },
        jobs(2),
        budget,
    )
    .unwrap();
    let Finished::Done { cpu, wall, .. } = &finished[0] else {
        panic!("a sleeping case is not over its CPU budget: {finished:?}");
    };
    assert!(
        *cpu < budget.cpu() && *wall >= Duration::from_millis(400),
        "{cpu:?} {wall:?}"
    );
    let Finished::OverCpu { cpu, .. } = &finished[1] else {
        panic!("a busy case over its CPU budget fails: {finished:?}");
    };
    assert!(*cpu > budget.cpu(), "{cpu:?}");
}

#[test]
fn a_case_still_running_at_the_wall_backstop_is_hung_and_the_others_still_finish() {
    // The hung case waits until the test lets it go, so its thread ends.
    let (release, hold) = mpsc::channel::<()>();
    let hold = Arc::new(Mutex::new(hold));
    let budget = CaseBudget::new(Duration::from_millis(100), Duration::from_millis(200));
    let started = std::time::Instant::now();
    let finished = run_cases(
        vec!["fast", "hangs", "fast", "fast"],
        move |&case| {
            if case == "hangs" {
                let hold = hold.lock().unwrap();
                // Nothing is ever sent: the wait ends when the test drops
                // `release`, which closes the channel.
                match hold.recv() {
                    Ok(()) | Err(mpsc::RecvError) => {}
                }
            }
            case.len()
        },
        jobs(1),
        budget,
    )
    .unwrap();
    let waited = started.elapsed();
    drop(release);
    assert_eq!(values(&finished), [Some(4), None, Some(4), Some(4)]);
    let Finished::Hung { wall } = &finished[1] else {
        panic!("expected a hang, got {:?}", finished[1].wall());
    };
    assert!(*wall >= budget.wall(), "{wall:?}");
    // With one job, the cases after the hung one ran on a fresh worker.
    assert!(waited < Duration::from_secs(10), "{waited:?}");
}

#[test]
fn a_panicking_case_is_reported_with_its_message() {
    let finished = run_cases(
        vec![1, 2, 3],
        |&n| {
            assert_ne!(n, 2, "case two broke");
            n
        },
        jobs(2),
        GENEROUS,
    )
    .unwrap();
    assert_eq!(values(&finished), [Some(1), None, Some(3)]);
    let Finished::Failed { message, .. } = &finished[1] else {
        panic!("expected a panic");
    };
    assert!(message.contains("case two broke"), "{message}");
}

#[test]
fn no_cases_need_no_workers() {
    let finished = run_cases(Vec::<u8>::new(), |&n| n, jobs(4), GENEROUS).unwrap();
    assert!(finished.is_empty());
}

#[test]
fn jobs_parse_from_the_command_line() {
    assert_eq!("3".parse::<Jobs>().unwrap(), jobs(3));
    assert!("0".parse::<Jobs>().is_err());
    assert!("many".parse::<Jobs>().is_err());
    assert!(Jobs::available().unwrap().get() >= 1);
}
