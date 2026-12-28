//! Recovery copies. Unsaved work is written to a file of its own every few
//! minutes and offered at the next start if the program did not close normally.
//! The user's project file is never touched.
//!
//! Every window has a name in the folder, such as `1234-0`, with the copy in
//! `1234-0.sslicer`. It holds a lock on `1234-0.lock` while it runs; the system
//! drops the lock even after a crash, so an unlocked copy is a lost one.

use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use sslicer_core::project::{EXTENSION, Project, Settings, Setup};

/// Time between copies while there are new changes.
const EVERY: Duration = Duration::from_secs(120);
/// The same before a long job, when a crash is most likely.
const BEFORE_JOB: Duration = Duration::from_secs(10);

/// What a copy holds: the edit counter and the settings.
pub type State = (u64, Settings);

/// A name in the folder that this window has locked.
struct Slot {
    file: PathBuf,
    _lock: File,
}

impl Slot {
    /// Locks `name`; `None` when another window has it.
    fn claim(dir: &Path, name: &str) -> io::Result<Option<Slot>> {
        let lock = File::create(dir.join(format!("{name}.lock")))?;
        match lock.try_lock() {
            Ok(()) => Ok(Some(Slot {
                file: dir.join(format!("{name}.{EXTENSION}")),
                _lock: lock,
            })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }

    /// Deletes the copy and gives up the name.
    fn delete(self) {
        let _ = fs::remove_file(&self.file);
        let _ = fs::remove_file(self.file.with_extension("lock"));
    }
}

pub struct Recovery {
    own: Slot,
    /// Copies of windows that crashed, oldest first.
    lost: Vec<Slot>,
    writer: Option<JoinHandle<sslicer_core::Result<()>>>,
    /// What the own copy holds, if there is one.
    held: Option<State>,
    /// Last write, or the start.
    last: Instant,
    /// The last write failed; the user is told once.
    failed: bool,
}

impl Recovery {
    /// Finds lost copies in `dir` and reserves a name for this window.
    pub fn start(dir: &Path) -> io::Result<Recovery> {
        fs::create_dir_all(dir)?;
        // One window at a time: names are locked just after they are created.
        let gate = File::create(dir.join("gate"))?;
        gate.lock()?;
        let files: Vec<String> = fs::read_dir(dir)?
            .filter_map(|f| f.ok()?.file_name().into_string().ok())
            .collect();
        // Half-written files are named `.1234-0.sslicer.1234.tmp`.
        let name = |f: &str| {
            f.trim_start_matches('.')
                .split('.')
                .next()
                .map(String::from)
        };
        let ours = |n: &String| n.bytes().all(|b| b.is_ascii_digit() || b == b'-') && !n.is_empty();
        let names: BTreeSet<String> = files.iter().filter_map(|f| name(f)).filter(ours).collect();
        let mut lost = Vec::new();
        for n in &names {
            let Some(slot) = Slot::claim(dir, n)? else {
                continue;
            };
            let unfinished = files.iter().filter(|f| f.starts_with(&format!(".{n}.")));
            unfinished.for_each(|f| drop(fs::remove_file(dir.join(f))));
            if slot.file.exists() {
                lost.push(slot);
            } else {
                slot.delete();
            }
        }
        lost.sort_by_cached_key(|s| fs::metadata(&s.file).and_then(|m| m.modified()).ok());
        let pid = std::process::id();
        let mut free = (0..)
            .map(|n| format!("{pid}-{n}"))
            .filter(|n| !names.contains(n));
        let own = loop {
            let name = free.next().expect("numbers do not run out");
            if let Some(slot) = Slot::claim(dir, &name)? {
                break slot;
            }
        };
        Ok(Recovery {
            own,
            lost,
            writer: None,
            held: None,
            last: Instant::now(),
            failed: false,
        })
    }

    /// Keeps the copy up to date; call it often. `changes` is the unsaved work, if
    /// any, and `work` collects it for writing. Returns when to call again at the
    /// latest, or the message of a new failure.
    pub fn update(
        &mut self,
        changes: Option<State>,
        before_job: bool,
        work: impl FnOnce() -> (Project, Setup),
    ) -> Result<Option<Duration>, String> {
        if let Some(writer) = &self.writer {
            if !writer.is_finished() {
                return Ok(Some(Duration::from_millis(200)));
            }
            self.finish_writing()?;
        }
        let Some(state) = changes else {
            // Saved or discarded.
            if self.held.take().is_some() {
                let _ = fs::remove_file(&self.own.file);
            }
            return Ok(None);
        };
        if self.held.as_ref() == Some(&state) {
            return Ok(None);
        }
        let every = if before_job { BEFORE_JOB } else { EVERY };
        let left = every.saturating_sub(self.last.elapsed());
        if !left.is_zero() {
            return Ok(Some(left));
        }
        let (project, setup) = work();
        let file = self.own.file.clone();
        self.held = Some(state);
        self.last = Instant::now();
        self.writer = Some(std::thread::spawn(move || {
            project.save(&setup, &file, true)
        }));
        Ok(Some(Duration::from_millis(200)))
    }

    fn finish_writing(&mut self) -> Result<(), String> {
        let Some(writer) = self.writer.take() else {
            return Ok(());
        };
        let result = match writer.join() {
            Ok(r) => r.map_err(|e| e.to_string()),
            Err(_) => Err("the writer crashed".into()),
        };
        let first = !std::mem::replace(&mut self.failed, result.is_err());
        match result {
            Err(e) => {
                log::warn!("no recovery copy: {e}");
                // An older copy may still be there; try again after the usual time.
                self.held = self
                    .own
                    .file
                    .exists()
                    .then(|| (u64::MAX, Settings::default()));
                if first { Err(e) } else { Ok(()) }
            }
            Ok(()) => Ok(()),
        }
    }

    /// The newest lost copy: its file, its age and how many more there are.
    pub fn offer(&self) -> Option<(&Path, Duration, usize)> {
        let slot = self.lost.last()?;
        let time = fs::metadata(&slot.file).and_then(|m| m.modified()).ok();
        let age = time.and_then(|t| t.elapsed().ok()).unwrap_or_default();
        Some((&slot.file, age, self.lost.len() - 1))
    }

    /// Deletes the offered copy.
    pub fn delete_offer(&mut self) {
        self.lost.pop().into_iter().for_each(Slot::delete);
    }

    /// Leaves all lost copies for the next start.
    pub fn postpone(&mut self) {
        self.lost.clear();
    }

    /// The offered copy was opened and holds `state`: it is this window's from now
    /// on. The other ones wait for the next start.
    pub fn adopt(&mut self, state: State) {
        let _ = self.finish_writing();
        let Some(slot) = self.lost.pop() else { return };
        let old = std::mem::replace(&mut self.own, slot);
        // Work from before the dialog was answered stays, as a lost copy.
        if self.held.replace(state).is_none() {
            old.delete();
        }
        self.postpone();
    }

    /// Makes the next copy due now.
    #[cfg(test)]
    pub fn make_due(&mut self) {
        self.last -= EVERY;
    }

    #[cfg(test)]
    pub fn is_writing(&self) -> bool {
        self.writer.is_some()
    }

    #[cfg(test)]
    pub fn file(&self) -> PathBuf {
        self.own.file.clone()
    }

    /// Call when the program closes; `keep` leaves the copy for the next start.
    pub fn close(mut self, keep: bool) {
        let _ = self.finish_writing();
        if !keep {
            self.own.delete();
        }
    }
}
