//! Snapshot undo/redo.

/// Older snapshots are dropped beyond this many.
const MAX_STEPS: usize = 100;

/// Undo/redo stack of whole-state snapshots (e.g. of a
/// [`Scene`](crate::scene::Scene)). Call [`History::record`] before each edit.
// ponytail: full copies; store per-object diffs if memory becomes a problem.
#[derive(Debug, Default)]
pub struct History<T> {
    undo: Vec<T>,
    redo: Vec<T>,
}

impl<T: Clone> History<T> {
    /// An empty history.
    pub fn new() -> Self {
        History {
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    /// Saves `state` before it is changed; clears the redo stack.
    pub fn record(&mut self, state: &T) {
        if self.undo.len() == MAX_STEPS {
            self.undo.remove(0);
        }
        self.undo.push(state.clone());
        self.redo.clear();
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
