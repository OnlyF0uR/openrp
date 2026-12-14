//! Where the user has been: the pages a mouse's side buttons (or
//! Alt+Left and Alt+Right) go back and forward between, as in a browser.
//!
//! Nothing that opens a page reports here. The screen says where it is
//! once a frame ([`History::visit`]) and a change of place is a step, so a
//! page opened by any means, now or later, can be gone back to.

use crate::library::Kind;

/// Places kept to go back to at most; the oldest go first.
const DEPTH: usize = 100;

/// A page of the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Place {
    /// A conversation: a story, a chat, or Home while nothing is begun.
    Story(u64),
    /// A library page: its index, or the form of the record with this id.
    Library(Kind, Option<String>),
}

/// The places before and after the one showing.
#[derive(Default)]
pub(super) struct History {
    here: Option<Place>,
    back: Vec<Place>,
    forward: Vec<Place>,
}

impl History {
    /// The place showing, as last told.
    pub(super) fn here(&self) -> Option<&Place> {
        self.here.as_ref()
    }

    /// Says where the user is. Somewhere new is a step: the place left
    /// can be gone back to, and nothing is ahead any more.
    pub(super) fn visit(&mut self, place: Place) {
        if self.here.as_ref() == Some(&place) {
            return;
        }
        if let Some(left) = self.here.replace(place) {
            push(&mut self.back, left);
            self.forward.clear();
        }
    }

    /// Steps back (or `forward`) to the nearest place `exists` still
    /// finds, and returns it; `None` when there is none, and nothing moved.
    /// The caller goes there and says where it arrived ([`History::arrive`]).
    pub(super) fn step(&mut self, forward: bool, exists: impl Fn(&Place) -> bool) -> Option<Place> {
        let (from, to) =
            if forward { (&mut self.forward, &mut self.back) } else { (&mut self.back, &mut self.forward) };
        // What is gone (a deleted story, a record) is dropped on the way.
        let place = loop {
            let place = from.pop()?;
            if exists(&place) && self.here.as_ref() != Some(&place) {
                break place;
            }
        };
        if let Some(left) = self.here.replace(place.clone()) {
            push(to, left);
        }
        Some(place)
    }

    /// Says where a step ended: there, without it being a step itself.
    pub(super) fn arrive(&mut self, place: Place) {
        self.here = Some(place);
    }
}

/// Adds `place` to `places`, not twice in a row, dropping the oldest past
/// [`DEPTH`].
fn push(places: &mut Vec<Place>, place: Place) {
    if places.last() != Some(&place) {
        places.push(place);
    }
    if places.len() > DEPTH {
        places.remove(0);
    }
}

#[cfg(test)]
mod tests {
    use super::{DEPTH, History, Place};
    use crate::library::Kind;

    #[test]
    fn steps_go_back_and_forward_until_somewhere_new() {
        let mut history = History::default();
        let index = Place::Library(Kind::Character, None);
        let form = Place::Library(Kind::Character, Some("mira".into()));
        assert_eq!(history.step(false, |_| true), None, "nowhere to go back to yet");
        for place in [Place::Story(1), Place::Story(1), index.clone(), form.clone()] {
            history.visit(place);
        }
        assert_eq!(history.step(false, |_| true), Some(index.clone()));
        assert_eq!(history.step(false, |_| true), Some(Place::Story(1)));
        assert_eq!(history.step(false, |_| true), None);
        assert_eq!(history.step(true, |_| true), Some(index.clone()));
        assert_eq!(history.step(true, |_| true), Some(form));
        assert_eq!(history.step(true, |_| true), None);
        // Back once, then somewhere new: the form is no longer ahead.
        assert_eq!(history.step(false, |_| true), Some(index.clone()));
        history.visit(Place::Story(2));
        assert_eq!(history.step(true, |_| true), None);
        assert_eq!(history.step(false, |_| true), Some(index));
    }

    #[test]
    fn places_that_are_gone_are_skipped() {
        let mut history = History::default();
        for id in [1, 2, 3, 2, 4] {
            history.visit(Place::Story(id));
        }
        // Story 2 was deleted: back from 4 lands on 3, then on 1.
        let exists = |place: &Place| *place != Place::Story(2);
        assert_eq!(history.step(false, exists), Some(Place::Story(3)));
        assert_eq!(history.step(false, exists), Some(Place::Story(1)));
        assert_eq!(history.step(false, exists), None);
        assert_eq!(history.here(), Some(&Place::Story(1)));
        // A step that ended elsewhere is where the next one starts.
        history.arrive(Place::Story(9));
        assert_eq!(history.step(true, exists), Some(Place::Story(3)));
        assert_eq!(history.step(false, exists), Some(Place::Story(9)));
    }

    #[test]
    fn the_oldest_places_are_forgotten() {
        let mut history = History::default();
        for id in 0..=(DEPTH as u64 + 20) {
            history.visit(Place::Story(id));
        }
        let mut steps = 0;
        while history.step(false, |_| true).is_some() {
            steps += 1;
        }
        assert_eq!(steps, DEPTH);
    }
}
