//! One bounded disk worker. A slow disk cannot block the sampler or grow a queue.
use crate::{
    config::Config,
    detector::Pending,
    model::{Record, Sample, now_ms},
    storage::{Storage, Usage},
};
use anyhow::Result;
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Condvar, Mutex, mpsc},
    thread::JoinHandle,
};
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Status {
    pub usage: Usage,
    pub error: String,
    pub omitted_jobs: u64,
}
enum Job {
    Append(Record),
    Samples(Vec<Arc<Sample>>),
    Incident(Pending),
    PrepareConfigure(Box<Config>, mpsc::Sender<std::result::Result<(), String>>),
    CommitConfigure(mpsc::Sender<std::result::Result<(), String>>),
    CancelConfigure(mpsc::Sender<()>),
    Barrier(mpsc::Sender<()>),
    Stop,
}
#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    omitted: u64,
}
struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
    space: Condvar,
    status: Mutex<Status>,
}
pub struct Recorder {
    pub root: PathBuf,
    prepared_root: Option<PathBuf>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
impl Recorder {
    pub fn new(config: &Config) -> Result<Self> {
        let mut store = Storage::new(config)?;
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue::default()),
            ready: Condvar::new(),
            space: Condvar::new(),
            status: Mutex::new(Status {
                usage: store.usage.clone(),
                ..Default::default()
            }),
        });
        let worker = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("history-writer".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let mut configuration_error = String::new();
                let mut prepared_store = None;
                loop {
                    let (job, missed) = {
                        let mut q = worker.queue.lock().unwrap_or_else(|p| p.into_inner());
                        while q.jobs.is_empty() {
                            q = worker.ready.wait(q).unwrap_or_else(|p| p.into_inner());
                        }
                        let job = q.jobs.pop_front().expect("queued job");
                        let missed = std::mem::take(&mut q.omitted);
                        worker.space.notify_all();
                        (job, missed)
                    };
                    if matches!(job, Job::Stop) {
                        break;
                    }
                    if missed > 0 {
                        let _ = store.append(&Record::Event {
                            ts_ms: now_ms(),
                            name: "recording_incomplete".into(),
                            detail: format!("{missed} jobs omitted by bounded writer queue"),
                        });
                    }
                    let result = match job {
                        Job::Append(record) => store.append(&record),
                        Job::Samples(samples) => store.flush_samples(&samples),
                        Job::Incident(pending) => store.incident(&pending).map(|_| ()),
                        Job::PrepareConfigure(config, reply) => {
                            let result = Storage::open_prepared(&config)
                                .map(|replacement| prepared_store = Some(replacement));
                            if let Err(error) = &result {
                                configuration_error = format!("{error:#}");
                            }
                            let mut status =
                                worker.status.lock().unwrap_or_else(|p| p.into_inner());
                            status.error = configuration_error.clone();
                            let _ = reply.send(result.map_err(|error| format!("{error:#}")));
                            continue;
                        }
                        Job::CommitConfigure(reply) => {
                            let result = match prepared_store.take() {
                                Some(mut replacement) => {
                                    replacement.inherit_runtime_counters(&store);
                                    store = replacement;
                                    configuration_error.clear();
                                    let mut status =
                                        worker.status.lock().unwrap_or_else(|p| p.into_inner());
                                    status.usage = store.usage.clone();
                                    status.error.clear();
                                    Ok(())
                                }
                                None => Err("No recording configuration is prepared".into()),
                            };
                            let _ = reply.send(result);
                            continue;
                        }
                        Job::CancelConfigure(reply) => {
                            prepared_store = None;
                            let _ = reply.send(());
                            continue;
                        }
                        Job::Barrier(reply) => {
                            let _ = reply.send(());
                            continue;
                        }
                        Job::Stop => break,
                    };
                    let mut status = worker.status.lock().unwrap_or_else(|p| p.into_inner());
                    status.usage = store.usage.clone();
                    if let Err(e) = result {
                        status.omitted_jobs += 1;
                        status.error = format!("{e:#}");
                    } else {
                        status.error.clone_from(&configuration_error);
                    }
                }
            })?;
        Ok(Self {
            root: config.logs_dir.clone(),
            prepared_root: None,
            shared,
            thread: Some(thread),
        })
    }
    pub fn status(&self) -> Status {
        self.shared
            .status
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
    fn send(&self, job: Job) {
        let mut q = self.shared.queue.lock().unwrap_or_else(|p| p.into_inner());
        if let Job::Incident(pending) = &job {
            // A final snapshot replaces its queued provisional version without retaining two buffers.
            if let Some(existing) = q
                .jobs
                .iter_mut()
                .find(|j| matches!(j,Job::Incident(p) if p.header.id==pending.header.id))
            {
                *existing = job;
                self.shared.ready.notify_one();
                return;
            }
        }
        let full = if matches!(job, Job::Samples(_)) {
            q.jobs
                .iter()
                .filter(|j| matches!(j, Job::Samples(_)))
                .count()
                >= 2
        } else {
            q.jobs.len() >= 18
        };
        if full {
            q.omitted += 1;
            let mut status = self.shared.status.lock().unwrap_or_else(|p| p.into_inner());
            status.omitted_jobs += 1;
            status.error = "writer_queue_full".into();
            return;
        }
        q.jobs.push_back(job);
        self.shared.ready.notify_one();
    }
    fn control(&self, job: Job) {
        let mut q = self.shared.queue.lock().unwrap_or_else(|p| p.into_inner());
        while q.jobs.len() >= 18 {
            q = self.shared.space.wait(q).unwrap_or_else(|p| p.into_inner());
        }
        q.jobs.push_back(job);
        self.shared.ready.notify_one();
    }
    pub fn append(&self, record: Record) {
        self.send(Job::Append(record));
    }
    pub fn samples(&self, samples: Vec<Arc<Sample>>) {
        if !samples.is_empty() {
            self.send(Job::Samples(samples));
        }
    }
    pub fn incident(&self, pending: &Pending) {
        self.send(Job::Incident(pending.clone()));
    }
    /// Wait for the writer to accept the new storage before changing reader paths.
    pub fn configure(&mut self, config: &Config) -> Result<()> {
        self.prepare_configure(config)?;
        self.commit_configure()
    }

    /// Prepare a destination without replacing the active writer or rotating any captures.
    pub fn prepare_configure(&mut self, config: &Config) -> Result<()> {
        anyhow::ensure!(
            self.prepared_root.is_none(),
            "A recording configuration is already prepared"
        );
        let (tx, rx) = mpsc::channel();
        self.control(Job::PrepareConfigure(Box::new(config.clone()), tx));
        rx.recv()?.map_err(anyhow::Error::msg)?;
        self.prepared_root = Some(config.logs_dir.clone());
        Ok(())
    }

    /// Select the prepared store after the configuration has been saved successfully.
    /// This acknowledgement performs no filesystem operations.
    pub fn commit_configure(&mut self) -> Result<()> {
        let root = self
            .prepared_root
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("No recording configuration is prepared"))?
            .clone();
        let (tx, rx) = mpsc::channel();
        self.control(Job::CommitConfigure(tx));
        rx.recv()?.map_err(anyhow::Error::msg)?;
        self.root = root;
        self.prepared_root = None;
        Ok(())
    }

    pub fn cancel_configure(&mut self) -> Result<()> {
        let (tx, rx) = mpsc::channel();
        self.control(Job::CancelConfigure(tx));
        rx.recv()?;
        self.prepared_root = None;
        Ok(())
    }
    pub fn barrier(&self) -> Result<()> {
        let (tx, rx) = mpsc::channel();
        self.control(Job::Barrier(tx));
        rx.recv()?;
        Ok(())
    }
}
impl Drop for Recorder {
    fn drop(&mut self) {
        self.control(Job::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_reconfiguration_is_acknowledged_and_failures_remain_visible() {
        let temp = tempfile::tempdir().unwrap();
        let mut config = Config {
            logs_dir: temp.path().join("first"),
            ..Config::default()
        };
        let mut recorder = Recorder::new(&config).unwrap();
        let original = recorder.root.clone();
        let blocker = temp.path().join("not-a-directory");
        std::fs::write(&blocker, b"preserve").unwrap();
        config.logs_dir = blocker.join("child");
        assert!(recorder.configure(&config).is_err());
        assert_eq!(recorder.root, original);
        recorder.append(Record::Event {
            ts_ms: now_ms(),
            name: "test".into(),
            detail: "successful write after rejected configuration".into(),
        });
        recorder.barrier().unwrap();
        assert!(!recorder.status().error.is_empty());
        assert_eq!(recorder.status().omitted_jobs, 0);
        config.logs_dir = temp.path().join("second");
        recorder.prepare_configure(&config).unwrap();
        assert_eq!(recorder.root, original);
        recorder.cancel_configure().unwrap();
        assert_eq!(recorder.root, original);
        recorder.prepare_configure(&config).unwrap();
        recorder.commit_configure().unwrap();
        assert_eq!(recorder.root, config.logs_dir);
        assert!(recorder.status().error.is_empty());
        assert_eq!(std::fs::read(blocker).unwrap(), b"preserve");
    }
}

#[cfg(test)]
mod preparation_tests {
    use super::*;

    #[test]
    fn cancelling_lower_quota_preserves_active_writer_and_existing_captures() {
        let temp = tempfile::tempdir().unwrap();
        let config = Config {
            logs_dir: temp.path().into(),
            ..Config::default()
        };
        let old = temp.path().join("stutter-existing.jsonl.lz4");
        std::fs::write(&old, vec![b'x'; 2_000_001]).unwrap();
        let mut recorder = Recorder::new(&config).unwrap();
        let mut changed = config.clone();
        changed.history.ordinary_budget_bytes = 1_000_000;
        recorder.prepare_configure(&changed).unwrap();
        assert_eq!(std::fs::metadata(&old).unwrap().len(), 2_000_001);
        recorder.append(Record::Event {
            ts_ms: now_ms(),
            name: "during_prepare".into(),
            detail: String::new(),
        });
        recorder.barrier().unwrap();
        recorder.cancel_configure().unwrap();
        recorder.append(Record::Event {
            ts_ms: now_ms(),
            name: "after_cancel".into(),
            detail: String::new(),
        });
        recorder.barrier().unwrap();
        assert_eq!(std::fs::metadata(&old).unwrap().len(), 2_000_001);
        assert_eq!(recorder.root, config.logs_dir);
        recorder.prepare_configure(&changed).unwrap();
        recorder.commit_configure().unwrap();
        recorder.append(Record::Event {
            ts_ms: now_ms(),
            name: "after_commit".into(),
            detail: String::new(),
        });
        recorder.barrier().unwrap();
        assert!(
            !old.exists(),
            "the new quota applies only after a committed write"
        );
    }
}
