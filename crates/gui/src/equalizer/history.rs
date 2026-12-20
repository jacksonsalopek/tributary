use super::selection::Selection;
use std::collections::VecDeque;
use tributary_sdk::mixer::Equalizer;

const LIMIT: usize = 64;

#[derive(Clone, Copy)]
pub(super) enum Direction {
    Undo,
    Redo,
}

#[derive(Clone)]
pub(super) struct Edit {
    pub eq: Equalizer,
    selection: Selection,
}

#[derive(Default)]
pub(super) struct History {
    pub selection: Selection,
    undo: VecDeque<Edit>,
    redo: Vec<Edit>,
}

impl History {
    pub fn record(&mut self, before: Equalizer) {
        if self.undo.len() == LIMIT {
            self.undo.pop_front();
        }
        self.undo.push_back(Edit {
            eq: before,
            selection: self.selection.clone(),
        });
        self.redo.clear();
    }

    pub fn destination(&self, direction: Direction) -> Option<&Edit> {
        match direction {
            Direction::Undo => self.undo.back(),
            Direction::Redo => self.redo.last(),
        }
    }

    /// Move the cursor only after the daemon accepts this change.
    pub fn moved(&mut self, direction: Direction, before: Equalizer) {
        let previous = Edit {
            eq: before,
            selection: self.selection.clone(),
        };
        let applied = match direction {
            Direction::Undo => {
                let applied = self.undo.pop_back().expect("undo destination");
                self.redo.push(previous);
                applied
            }
            Direction::Redo => {
                let applied = self.redo.pop().expect("redo destination");
                self.undo.push_back(previous);
                applied
            }
        };
        self.selection = applied.selection;
    }
}

#[derive(Default)]
pub(super) struct Session {
    pub history: History,
    pub editing_b: bool,
    pub right_input: bool,
    pub spectrum_channel: u32,
    pub spectrum_settings: super::spectrum::Settings,
    other: Option<(Equalizer, History)>,
}

impl Session {
    pub fn alternate<'a>(&'a self, current: &'a Equalizer) -> &'a Equalizer {
        self.other.as_ref().map_or(current, |(eq, _)| eq)
    }

    pub fn switched(&mut self, previous: Equalizer) {
        let alternate_history = self.other.take().map_or_else(
            || History {
                selection: self.history.selection.clone(),
                ..History::default()
            },
            |(_, history)| history,
        );
        let previous_history = std::mem::replace(&mut self.history, alternate_history);
        self.other = Some((previous, previous_history));
        self.editing_b = !self.editing_b;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tributary_sdk::mixer::EqPreset;

    #[test]
    fn undo_redo_restore_selection_and_branch_on_new_edits() {
        let flat: Equalizer = EqPreset::Flat.into();
        let warm: Equalizer = EqPreset::Warm.into();
        let mut history = History {
            selection: Selection::single(2),
            ..History::default()
        };
        history.selection.toggle(0);
        history.selection.primary = 2;
        let original_group = history.selection.clone();
        history.record(flat.clone());
        history.selection = Selection::single(1);
        assert_eq!(history.destination(Direction::Undo).unwrap().eq, flat);
        history.moved(Direction::Undo, warm.clone());
        assert_eq!(history.selection, original_group);
        assert_eq!(history.destination(Direction::Redo).unwrap().eq, warm);
        history.moved(Direction::Redo, flat.clone());
        assert_eq!(history.selection.primary, 1);
        history.moved(Direction::Undo, warm);
        history.record(flat);
        assert!(history.destination(Direction::Redo).is_none());
    }

    #[test]
    fn comparison_restores_bypass_bands_and_independent_history() {
        let a: Equalizer = EqPreset::Warm.into();
        let mut b: Equalizer = EqPreset::Bright.into();
        b.enabled = false;
        b.bands[1].enabled = false;
        let mut session = Session::default();
        session.history.selection = Selection::single(1);
        assert_eq!(session.alternate(&a), &a);
        session.switched(a.clone());
        assert!(session.editing_b);
        assert_eq!(session.history.selection.primary, 1);
        session.history.record(a.clone());
        session.history.selection = Selection::single(2);
        assert_eq!(session.alternate(&b), &a);
        session.switched(b.clone());
        assert!(!session.editing_b);
        assert_eq!(session.history.selection.primary, 1);
        assert!(session.history.destination(Direction::Undo).is_none());
        assert_eq!(session.alternate(&a), &b);
        session.switched(a.clone());
        assert_eq!(session.history.selection.primary, 2);
        assert_eq!(session.history.destination(Direction::Undo).unwrap().eq, a);
    }
}
