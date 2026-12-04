//! Optional, passive telemetry for a single foreground operation.
use serde::Serialize;
use std::cell::RefCell;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    LocalRead,
    LocalWrite,
    LocalFlush,
    VaultRead,
    VaultWrite,
    VaultFlush,
    VaultMetadata,
    VaultPackCheck,
    Hash,
    Compress,
    DecodeVerify,
    LocalMetadata,
}

const STAGES: [Stage; 12] = [
    Stage::LocalRead,
    Stage::LocalWrite,
    Stage::LocalFlush,
    Stage::VaultRead,
    Stage::VaultWrite,
    Stage::VaultFlush,
    Stage::VaultMetadata,
    Stage::VaultPackCheck,
    Stage::Hash,
    Stage::Compress,
    Stage::DecodeVerify,
    Stage::LocalMetadata,
];

#[derive(Serialize)]
pub struct StageProgress {
    pub stage: Stage,
    pub elapsed_ms: f64,
    pub completed_bytes: u64,
}

#[derive(Clone, Copy, Default, Serialize)]
pub struct PackAccesses {
    pub metadata_opens: u64,
    pub payload_opens: u64,
    pub verification_opens: u64,
    pub staged_creates: u64,
}

pub(crate) enum PackAccess {
    Metadata,
    Payload,
    Verification,
    Create,
}

#[derive(Serialize)]
pub struct Sample {
    pub event: &'static str,
    pub elapsed_ms: f64,
    pub process_cpu_ms: Option<f64>,
    pub active_stage: Option<Stage>,
    pub vault_transport: Option<&'static str>,
    pub stages: [StageProgress; STAGES.len()],
    pub finished: bool,
    pub pack_accesses: PackAccesses,
}

#[derive(Clone, Copy, Default)]
struct Counter {
    elapsed: Duration,
    bytes: u64,
}

#[derive(Default)]
struct Tracker {
    counters: [Counter; STAGES.len()],
    pack_accesses: PackAccesses,
    active: Option<(Stage, Instant)>,
    vault_transport: Option<&'static str>,
}

thread_local! {
    static OBSERVER: RefCell<Option<Arc<Mutex<Tracker>>>> = const { RefCell::new(None) };
}

struct RestoreObserver(Option<Arc<Mutex<Tracker>>>);
impl Drop for RestoreObserver {
    fn drop(&mut self) {
        OBSERVER.with(|slot| slot.replace(self.0.take()));
    }
}

fn millis(duration: Duration) -> f64 {
    1000.0 * duration.as_secs_f64()
}

/// Run a foreground task while reporting cumulative samples about every
/// 250 ms, including when a filesystem call is blocked. The callback runs
/// on a sampler thread and should return promptly or forward the sample.
/// A final sample signals the end of sampling. The task result reports success.
pub fn observe<T>(task: impl FnOnce() -> T, mut emit: impl FnMut(Sample) + Send) -> T {
    let tracker = Arc::new(Mutex::new(Tracker::default()));
    let previous = OBSERVER.with(|slot| slot.replace(Some(tracker.clone())));
    let _restore = RestoreObserver(previous);
    let started = Instant::now();
    let cpu_started = process_cpu();
    let (done, receiver) = mpsc::channel::<()>();
    std::thread::scope(|scope| {
        scope.spawn(move || loop {
            let finished = !matches!(
                receiver.recv_timeout(Duration::from_millis(250)),
                Err(mpsc::RecvTimeoutError::Timeout)
            );
            let sample = {
                let tracker = tracker.lock().unwrap();
                let stages = std::array::from_fn(|i| {
                    let stage = STAGES[i];
                    let counter = tracker.counters[i];
                    let in_flight = tracker
                        .active
                        .filter(|(active, _)| *active == stage)
                        .map_or(Duration::ZERO, |(_, start)| start.elapsed());
                    StageProgress {
                        stage,
                        elapsed_ms: millis(counter.elapsed + in_flight),
                        completed_bytes: counter.bytes,
                    }
                });
                Sample {
                    event: "transfer_progress",
                    elapsed_ms: millis(started.elapsed()),
                    process_cpu_ms: cpu_started
                        .zip(process_cpu())
                        .map(|(start, end)| millis(end.saturating_sub(start))),
                    active_stage: tracker.active.map(|(stage, _)| stage),
                    vault_transport: tracker.vault_transport,
                    stages,
                    pack_accesses: tracker.pack_accesses,
                    finished,
                }
            };
            emit(sample);
            if finished {
                break;
            }
        });
        // Moving the sender into this scope also disconnects on task unwind.
        let done = done;
        let result = task();
        drop(done);
        result
    })
}

pub(crate) fn set_transport(transport: &'static str) {
    OBSERVER.with(|slot| {
        if let Some(tracker) = slot.borrow().as_ref() {
            tracker.lock().unwrap().vault_transport = Some(transport);
        }
    });
}

pub(crate) fn pack_access(access: PackAccess) {
    OBSERVER.with(|slot| {
        if let Some(tracker) = slot.borrow().as_ref() {
            let mut tracker = tracker.lock().unwrap();
            let counts = &mut tracker.pack_accesses;
            match access {
                PackAccess::Metadata => counts.metadata_opens += 1,
                PackAccess::Payload => counts.payload_opens += 1,
                PackAccess::Verification => counts.verification_opens += 1,
                PackAccess::Create => counts.staged_creates += 1,
            }
        }
    });
}

/// Attribute successful metadata opens on the foreground thread or its
/// scoped workers to the current operation's counters.
pub(crate) fn metadata_pack_counter() -> impl Fn() + Send + Sync {
    let tracker = OBSERVER.with(|slot| slot.borrow().clone());
    move || {
        if let Some(tracker) = &tracker {
            tracker.lock().unwrap().pack_accesses.metadata_opens += 1;
        }
    }
}

pub(crate) fn enabled() -> bool {
    OBSERVER.with(|slot| slot.borrow().is_some())
}

struct Watch {
    tracker: Arc<Mutex<Tracker>>,
    stage: Stage,
    started: Instant,
    bytes: u64,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let mut tracker = self.tracker.lock().unwrap();
        tracker.active = None;
        let counter = &mut tracker.counters[self.stage as usize];
        counter.elapsed += self.started.elapsed();
        counter.bytes += self.bytes;
    }
}

fn start(stage: Stage) -> Option<Watch> {
    OBSERVER.with(|slot| {
        let tracker = slot.borrow().as_ref()?.clone();
        let started = Instant::now();
        let mut state = tracker.lock().unwrap();
        // Keep time exclusive if a coarse metadata wrapper calls another probe.
        if state.active.is_some() {
            return None;
        }
        state.active = Some((stage, started));
        drop(state);
        Some(Watch {
            tracker,
            stage,
            started,
            bytes: 0,
        })
    })
}

pub(crate) fn measure<T>(
    stage: Stage,
    bytes: u64,
    task: impl FnOnce() -> std::io::Result<T>,
) -> std::io::Result<T> {
    let mut watch = start(stage);
    let result = task();
    if result.is_ok() {
        if let Some(watch) = &mut watch {
            watch.bytes = bytes;
        }
    }
    result
}

pub(crate) fn hash(data: &[u8]) -> blake3::Hash {
    let mut watch = start(Stage::Hash);
    let hash = blake3::hash(data);
    if let Some(watch) = &mut watch {
        watch.bytes = data.len() as u64;
    }
    hash
}

#[cfg(windows)]
fn process_cpu() -> Option<Duration> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // The pseudo-handle is owned by the process and each output is writable.
    let ok = unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    };
    let ticks =
        |value: FILETIME| (u64::from(value.dwHighDateTime) << 32) | u64::from(value.dwLowDateTime);
    (ok != 0).then(|| Duration::from_nanos((ticks(kernel) + ticks(user)).saturating_mul(100)))
}

#[cfg(target_os = "linux")]
fn process_cpu() -> Option<Duration> {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::ProcessCPUTime);
    Some(Duration::new(
        time.tv_sec.try_into().ok()?,
        time.tv_nsec.try_into().ok()?,
    ))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn process_cpu() -> Option<Duration> {
    None
}

#[cfg(test)]
#[test]
fn sampler_reports_blocked_stage_and_completed_bytes() {
    let (tx, rx) = mpsc::channel::<Sample>();
    observe(
        || {
            measure(Stage::VaultRead, 128, || {
                let sample = rx.recv_timeout(Duration::from_secs(3)).unwrap();
                assert!(sample.active_stage == Some(Stage::VaultRead));
                assert_eq!(sample.stages[Stage::VaultRead as usize].completed_bytes, 0);
                Ok(())
            })
            .unwrap()
        },
        move |sample| tx.send(sample).unwrap(),
    );
    let final_sample = rx.try_iter().last().unwrap();
    assert!(final_sample.finished);
    assert_eq!(
        final_sample.stages[Stage::VaultRead as usize].completed_bytes,
        128
    );
}
