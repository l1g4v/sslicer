//! Snapshot undo/redo.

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
}
