//! Snapshot undo/redo.

use std::collections::HashSet;

/// Older snapshots are dropped beyond this many.
const MAX_STEPS: usize = 100;
/// Older snapshots are dropped when all together hold more than this.
const MAX_BYTES: usize = 1 << 30;

/// A state that can be kept for undo.
pub trait Snapshot: Clone {
    /// `(address, bytes)` of every big block of memory it holds. Blocks shared
    /// by several snapshots have the same address and count once.
    fn blocks(&self) -> Vec<(usize, usize)> {
        Vec::new()
    }
}

/// Undo/redo stack of whole-state snapshots (e.g. of a
/// [`Project`](crate::project::Project)). Call [`History::record`] before each edit.
#[derive(Debug, Default)]
pub struct History<T> {
    undo: Vec<T>,
    redo: Vec<T>,
}

impl<T: Snapshot> History<T> {
    /// An empty history.
    pub fn new() -> Self {
        History {
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    /// Saves `state` before it is changed; clears the redo stack.
    pub fn record(&mut self, state: &T) {
        self.redo.clear();
        self.undo.push(state.clone());
        let (mut seen, mut bytes) = (HashSet::new(), 0);
        let fits = |s: &&T| {
            let new = s.blocks().into_iter().filter(|b| seen.insert(b.0));
            bytes += new.map(|b| b.1).sum::<usize>();
            bytes <= MAX_BYTES
        };
        let newest = self.undo.iter().rev().take(MAX_STEPS);
        // The last step can always be undone, however big it is.
        let keep = newest.take_while(fits).count().max(1);
        self.undo.drain(..self.undo.len() - keep);
    }

    /// Restores the previous snapshot. Returns false if there is none.
    pub fn undo(&mut self, state: &mut T) -> bool {
        let Some(prev) = self.undo.pop() else {
            return false;
        };
        self.redo.push(std::mem::replace(state, prev));
        true
    }

    /// Re-applies the last undone change. Returns false if there is none.
    pub fn redo(&mut self, state: &mut T) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(std::mem::replace(state, next));
        true
    }

    /// True when there is a snapshot to undo.
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// True when there is a snapshot to redo.
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A number and the blocks it pretends to hold.
    #[derive(Clone)]
    struct Fake(usize, Vec<(usize, usize)>);

    impl Snapshot for Fake {
        fn blocks(&self) -> Vec<(usize, usize)> {
            self.1.clone()
        }
    }

    /// Steps left after 150 edits, and the state they lead back to.
    fn steps(blocks: impl Fn(usize) -> Vec<(usize, usize)>) -> (usize, usize) {
        let mut history = History::new();
        for i in 0..150 {
            history.record(&Fake(i, blocks(i)));
        }
        let (mut state, mut count) = (Fake(150, Vec::new()), 0);
        while history.undo(&mut state) {
            count += 1;
        }
        (count, state.0)
    }

    #[test]
    fn old_steps_go_when_memory_runs_out() {
        assert_eq!(steps(|_| Vec::new()), (100, 50));
        // Shared blocks count once; 300 MB of its own per step leaves three.
        assert_eq!(steps(|_| vec![(7, 900 << 20)]), (100, 50));
        assert_eq!(steps(|i| vec![(i, 300 << 20)]), (3, 147));
        assert_eq!(steps(|i| vec![(i, 300 << 20), (999, 200 << 20)]), (2, 148));
        // One step stays, whatever its size.
        assert_eq!(steps(|i| vec![(i, 5 << 30)]), (1, 149));
    }
}
