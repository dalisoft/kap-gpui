//! Export order and state, free of UI and threads.
//!
//! One export encodes at a time. The slot stays taken until its worker returns, even after a
//! cancel, so a retry never overlaps the run it replaces. Every message from a worker carries
//! the run it belongs to and is ignored once that run is over.

pub type ExportId = u64;

/// One attempt at an export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Run {
    pub id: ExportId,
    attempt: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Queued,
    Running,
    Completed,
    Failed,
    Canceled,
}

impl Status {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }

    pub fn can_retry(self) -> bool {
        matches!(self, Self::Failed | Self::Canceled)
    }
}

#[derive(Debug)]
struct Entry {
    run: Run,
    status: Status,
}

#[derive(Debug, Default)]
pub struct Queue {
    entries: Vec<Entry>,
    slot: Option<Run>,
    last_id: ExportId,
}

impl Queue {
    pub fn push(&mut self) -> ExportId {
        self.last_id += 1;
        self.entries.push(Entry {
            run: Run {
                id: self.last_id,
                attempt: 0,
            },
            status: Status::Queued,
        });
        self.last_id
    }

    fn entry(&mut self, id: ExportId) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|entry| entry.run.id == id)
    }

    pub fn status(&self, id: ExportId) -> Option<Status> {
        self.entries
            .iter()
            .find(|entry| entry.run.id == id)
            .map(|entry| entry.status)
    }

    pub fn has_active(&self) -> bool {
        self.entries.iter().any(|entry| entry.status.is_active())
    }

    /// Takes the slot for the oldest queued export when it is free.
    pub fn start_next(&mut self) -> Option<Run> {
        if self.slot.is_some() {
            return None;
        }
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.status == Status::Queued)?;
        entry.status = Status::Running;
        self.slot = Some(entry.run);
        self.slot
    }

    /// The worker no longer encodes, so the next export may start.
    pub fn release(&mut self, run: Run) {
        if self.slot == Some(run) {
            self.slot = None;
        }
    }

    pub fn is_current(&self, run: Run) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.run == run && entry.status == Status::Running)
    }

    /// Returns false for a run that was canceled or replaced.
    pub fn finish(&mut self, run: Run, status: Status) -> bool {
        self.release(run);
        if !self.is_current(run) {
            return false;
        }
        if let Some(entry) = self.entry(run.id) {
            entry.status = status;
        }
        true
    }

    pub fn cancel(&mut self, id: ExportId) -> bool {
        match self.entry(id) {
            Some(entry) if entry.status.is_active() => {
                entry.status = Status::Canceled;
                true
            }
            _ => false,
        }
    }

    /// Queues again at the end of the line.
    pub fn retry(&mut self, id: ExportId) -> bool {
        let Some(at) = self
            .entries
            .iter()
            .position(|entry| entry.run.id == id && entry.status.can_retry())
        else {
            return false;
        };
        let mut entry = self.entries.remove(at);
        entry.run.attempt += 1;
        entry.status = Status::Queued;
        self.entries.push(entry);
        true
    }

    /// Only finished exports can be removed.
    pub fn remove(&mut self, id: ExportId) -> bool {
        let before = self.entries.len();
        self.entries
            .retain(|entry| entry.run.id != id || entry.status.is_active());
        self.entries.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_at_a_time_in_order() {
        let mut queue = Queue::default();
        let (a, b) = (queue.push(), queue.push());
        let run = queue.start_next().unwrap();
        assert_eq!(run.id, a);
        assert!(queue.start_next().is_none());
        assert!(queue.finish(run, Status::Completed));
        assert_eq!(queue.start_next().unwrap().id, b);
        assert_eq!(queue.status(a), Some(Status::Completed));
    }

    #[test]
    fn upload_frees_the_slot() {
        let mut queue = Queue::default();
        let (a, b) = (queue.push(), queue.push());
        let first = queue.start_next().unwrap();
        queue.release(first);
        let second = queue.start_next().unwrap();
        assert_eq!(second.id, b);
        assert!(queue.finish(first, Status::Failed));
        assert_eq!(queue.status(a), Some(Status::Failed));
        // Finishing the first must not free the second's slot.
        queue.push();
        assert!(queue.start_next().is_none());
    }

    #[test]
    fn canceled_run_cannot_touch_its_retry() {
        let mut queue = Queue::default();
        let id = queue.push();
        let old = queue.start_next().unwrap();
        assert!(queue.cancel(id));
        assert!(!queue.is_current(old));
        assert!(queue.retry(id));
        // The old worker still holds the slot.
        assert!(queue.start_next().is_none());
        assert!(!queue.finish(old, Status::Completed));
        assert_eq!(queue.status(id), Some(Status::Queued));
        let new = queue.start_next().unwrap();
        assert_ne!(old, new);
        assert!(!queue.finish(old, Status::Failed));
        assert!(queue.is_current(new));
        assert!(queue.finish(new, Status::Completed));
        assert!(!queue.retry(id));
    }

    #[test]
    fn canceled_while_queued_never_starts() {
        let mut queue = Queue::default();
        let id = queue.push();
        assert!(queue.has_active());
        assert!(queue.cancel(id));
        assert!(!queue.cancel(id));
        assert!(!queue.has_active());
        assert!(queue.start_next().is_none());
    }

    #[test]
    fn removes_only_finished() {
        let mut queue = Queue::default();
        let id = queue.push();
        assert!(!queue.remove(id));
        queue.cancel(id);
        assert!(queue.remove(id));
        assert_eq!(queue.status(id), None);
    }
}
