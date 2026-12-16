use super::*;
use std::sync::mpsc::{self, Receiver, SyncSender};

struct Edit {
    before: Config,
    after: Config,
    generation: u64,
}
struct Reply {
    edit: Edit,
    result: std::result::Result<(Config, bool), String>,
    active: Option<Config>,
}

pub(super) struct ConfigClient {
    sender: SyncSender<Edit>,
    replies: Receiver<Reply>,
    pub sent: Config,
    active: Config,
    generation: u64,
    pending: usize,
}

impl ConfigClient {
    pub fn new(path: PathBuf, initial: &Config, alive: Arc<AtomicBool>) -> Self {
        let (sender, edits) = mpsc::sync_channel::<Edit>(16);
        let (results, replies) = mpsc::channel();
        std::thread::spawn(move || {
            let mut failed_generation = None;
            while let Ok(edit) = edits.recv() {
                if !alive.load(Ordering::Relaxed) {
                    break;
                }
                let result = (|| -> Result<(Config, bool)> {
                    ensure!(failed_generation != Some(edit.generation), "An earlier configuration change failed; retry the draft after synchronization");
                    let body = serde_json::json!({"before":edit.before,"after":edit.after});
                    let command = format!("apply_patch {body}");
                    ensure!(command.len() <= 64 * 1024, "Configuration request exceeds 64 KiB");
                    match rpc(&path, &command) {
                        Ok(value) => Ok((serde_json::from_value(value["config"].clone())?, false)),
                        Err(original) => match save_offline(&path, &edit.before, &edit.after)? {
                            Some(config) => Ok((config, true)),
                            None => Err(original),
                        },
                    }
                })().map_err(|error| format!("{error:#}"));
                let active = if result.is_err() {
                    failed_generation = Some(edit.generation);
                    probe_status(&path)
                        .ok()
                        .and_then(|value| serde_json::from_value(value["config"].clone()).ok())
                } else {
                    None
                };
                if results
                    .send(Reply {
                        edit,
                        result,
                        active,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            sender,
            replies,
            sent: initial.clone(),
            active: initial.clone(),
            generation: 0,
            pending: 0,
        }
    }

    pub fn submit(&mut self, after: Config) -> Result<()> {
        after.validate()?;
        self.sender
            .try_send(Edit {
                before: self.sent.clone(),
                after: after.clone(),
                generation: self.generation,
            })
            .map_err(|_| anyhow::anyhow!("Configuration queue is full or stopped"))?;
        self.sent = after;
        self.pending += 1;
        Ok(())
    }

    pub fn poll(&mut self, draft: &mut Config) -> Option<String> {
        let mut feedback = None;
        while let Ok(reply) = self.replies.try_recv() {
            self.pending = self.pending.saturating_sub(1);
            match reply.result {
                Ok((actual, offline)) => {
                    // Keep edits typed after this request, including unsaved fields outside its domain.
                    if let Ok(patch) =
                        stutter_watch::config::ConfigPatch::between(&reply.edit.after, draft)
                        && let Ok(rebased) = patch.apply_to(&actual)
                    {
                        *draft = rebased;
                    }
                    self.active = actual.clone();
                    if self.pending == 0 {
                        self.sent = actual;
                    }
                    feedback = Some(if offline {
                        "Configuration: saved offline; recorder is not running.".into()
                    } else {
                        String::new()
                    });
                }
                Err(error) => {
                    if let Some(actual) = reply.active {
                        self.active = actual;
                    }
                    if reply.edit.generation == self.generation {
                        self.generation = self.generation.wrapping_add(1);
                        self.sent = self.active.clone();
                    }
                    feedback = Some(format!("Configuration: {error}"));
                }
            }
        }
        feedback
    }
}

fn save_offline(path: &Path, before: &Config, after: &Config) -> Result<Option<Config>> {
    // The same lock is held for the daemon's full lifetime. Keep it through the
    // save, so a starting daemon cannot race an offline editor.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(runtime(path)?.with_extension("lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
        Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
    }
    let current = Config::read_existing(path)?;
    let next = stutter_watch::config::ConfigPatch::between(before, after)?.apply_to(&current)?;
    next.save(path)?;
    Ok(Some(next))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(initial: &Config) -> (ConfigClient, Receiver<Edit>, mpsc::Sender<Reply>) {
        let (sender, edits) = mpsc::sync_channel(16);
        let (results, replies) = mpsc::channel();
        (
            ConfigClient {
                sender,
                replies,
                sent: initial.clone(),
                active: initial.clone(),
                generation: 0,
                pending: 0,
            },
            edits,
            results,
        )
    }

    #[test]
    fn queued_toggles_keep_order_and_failed_generations_retry_from_active_state() {
        let initial = Config::default();
        let (mut client, edits, replies) = fixture(&initial);
        let mut on = initial.clone();
        on.hud.enabled = true;
        client.submit(on.clone()).unwrap();
        client.submit(initial.clone()).unwrap();
        let first = edits.recv().unwrap();
        let second = edits.recv().unwrap();
        assert!(!first.before.hud.enabled && first.after.hud.enabled);
        assert!(second.before.hud.enabled && !second.after.hud.enabled);
        replies
            .send(Reply {
                edit: first,
                result: Err("save failed".into()),
                active: Some(initial.clone()),
            })
            .unwrap();
        let mut draft = initial.clone();
        client.poll(&mut draft);
        replies
            .send(Reply {
                edit: second,
                result: Err("earlier request failed".into()),
                active: Some(initial.clone()),
            })
            .unwrap();
        client.poll(&mut draft);
        client.submit(on).unwrap();
        let retry = edits.recv().unwrap();
        assert_eq!(retry.generation, 1);
        assert!(!retry.before.hud.enabled && retry.after.hud.enabled);
    }

    #[test]
    fn owner_acknowledgment_preserves_later_drafts_and_unrelated_owner_changes() {
        let initial = Config::default();
        let (mut client, edits, replies) = fixture(&initial);
        let mut intended = initial.clone();
        intended.hud.enabled = true;
        client.submit(intended.clone()).unwrap();
        let mut draft = intended.clone();
        draft.sample_ms = 1000;
        let mut actual = intended;
        actual.updates.last_checked_epoch_s = 123;
        replies
            .send(Reply {
                edit: edits.recv().unwrap(),
                result: Ok((actual, false)),
                active: None,
            })
            .unwrap();
        client.poll(&mut draft);
        assert_eq!(draft.sample_ms, 1000);
        assert!(draft.hud.enabled);
        assert_eq!(draft.updates.last_checked_epoch_s, 123);
        assert_eq!(client.sent.sample_ms, initial.sample_ms);
    }
}
