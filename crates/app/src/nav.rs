//! Back/forward navigation (SPEC checkpoint 5), as pure state with no UI and no `user.db`:
//!
//! - [`NavStack`]: the in-memory stack of visited entries, each with its query and direction.
//!   Visiting a new entry after going back drops the forward part.
//! - [`Debounce`]: the auto-selected first hit becomes a visit only once typing has paused
//!   for [`Debounce::DELAY`] seconds.
//! - [`direction_for`]: the direction a lookup of a word in a given language uses.

use dict_core::{Direction, EntryId, Lang, WordKey};

/// One visited entry. `id` is valid for the open `dict.db` only (the stack is not persisted).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Visit {
    pub id: EntryId,
    pub key: WordKey,
    /// The search box text when the entry was opened (for a clicked word: the word).
    pub query: String,
    pub direction: Direction,
}

impl Visit {
    /// What makes two visits the same place: the entry and the direction it was shown in
    /// (the Synonyms direction lays the same entry out differently).
    pub fn place(&self) -> (EntryId, Direction) {
        (self.id, self.direction)
    }
}

/// The back/forward stack. `cursor` points at the current visit.
#[derive(Debug, Default)]
pub struct NavStack {
    visits: Vec<Visit>,
    cursor: usize,
}

impl NavStack {
    /// At most this many visits are kept (the oldest are dropped).
    pub const CAP: usize = 500;

    pub fn current(&self) -> Option<&Visit> {
        self.visits.get(self.cursor)
    }

    /// Records a visit: drops everything after the current visit and pushes `v`. Re-visiting
    /// the current place pushes nothing. Returns whether a visit was pushed.
    pub fn visit(&mut self, v: Visit) -> bool {
        if self.current().is_some_and(|c| c.place() == v.place()) {
            return false;
        }
        if !self.visits.is_empty() {
            self.visits.truncate(self.cursor + 1);
        }
        self.visits.push(v);
        if self.visits.len() > Self::CAP {
            let extra = self.visits.len() - Self::CAP;
            self.visits.drain(..extra);
        }
        self.cursor = self.visits.len() - 1;
        true
    }

    /// Is `shown` (what the entry view shows now) something other than the current visit?
    /// That happens after typing (the auto-selected hit is not a visit yet) or when a search
    /// finds nothing.
    fn off_current(&self, shown: Option<(EntryId, Direction)>) -> bool {
        self.current().is_some_and(|c| Some(c.place()) != shown)
    }

    /// Whether [`Self::back`] would go anywhere.
    pub fn can_back(&self, shown: Option<(EntryId, Direction)>) -> bool {
        self.cursor > 0 || self.off_current(shown)
    }

    pub fn can_forward(&self) -> bool {
        self.cursor + 1 < self.visits.len()
    }

    /// Goes back. If the screen shows something other than the current visit, "back" first
    /// returns to the current visit itself (the cursor stays).
    pub fn back(&mut self, shown: Option<(EntryId, Direction)>) -> Option<&Visit> {
        if self.off_current(shown) {
            return self.current();
        }
        if self.cursor == 0 {
            return None;
        }
        self.cursor -= 1;
        self.current()
    }

    pub fn forward(&mut self) -> Option<&Visit> {
        if !self.can_forward() {
            return None;
        }
        self.cursor += 1;
        self.current()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.visits.len()
    }
}

/// What [`Debounce::poll`] says.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Poll {
    /// Nothing pending.
    Idle,
    /// Pending; due in this many seconds.
    Wait(f64),
    /// Due now (reported once).
    Fire,
}

/// A one-shot timer restarted by every keystroke. Times are seconds (egui's `input.time`).
#[derive(Debug, Default)]
pub struct Debounce {
    deadline: Option<f64>,
}

impl Debounce {
    /// SPEC: the auto-selected first hit is opened "once typing pauses for ~500 ms".
    pub const DELAY: f64 = 0.5;

    pub fn start(&mut self, now: f64) {
        self.deadline = Some(now + Self::DELAY);
    }

    pub fn cancel(&mut self) {
        self.deadline = None;
    }

    pub fn poll(&mut self, now: f64) -> Poll {
        match self.deadline {
            None => Poll::Idle,
            Some(d) if now >= d => {
                self.deadline = None;
                Poll::Fire
            }
            Some(d) => Poll::Wait(d - now),
        }
    }
}

/// The direction a lookup of a word in `lang` uses: a Spanish word is looked up ES→EN, an
/// English one EN→ES, or in Synonyms if that is the current direction.
pub fn direction_for(lang: Lang, current: Direction) -> Direction {
    match (lang, current) {
        (Lang::Es, _) => Direction::EsEn,
        (Lang::En, Direction::Synonyms) => Direction::Synonyms,
        (Lang::En, _) => Direction::EnEs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(id: i64, dir: Direction) -> Visit {
        Visit {
            id: EntryId(id),
            key: WordKey {
                lang: Lang::Es,
                word: format!("w{id}"),
                pos: "noun".into(),
            },
            query: format!("q{id}"),
            direction: dir,
        }
    }

    fn here(n: &NavStack) -> Option<i64> {
        n.current().map(|c| c.id.0)
    }

    fn place(id: i64) -> Option<(EntryId, Direction)> {
        Some((EntryId(id), Direction::EsEn))
    }

    #[test]
    fn empty_stack_goes_nowhere() {
        let mut n = NavStack::default();
        assert!(!n.can_back(None) && !n.can_forward());
        assert!(n.back(None).is_none());
        assert!(n.back(place(1)).is_none());
        assert!(n.forward().is_none());
        assert_eq!(here(&n), None);
    }

    #[test]
    fn back_and_forward() {
        let mut n = NavStack::default();
        for id in 1..=3 {
            assert!(n.visit(v(id, Direction::EsEn)));
        }
        assert_eq!((here(&n), n.len()), (Some(3), 3));
        assert!(n.can_back(place(3)) && !n.can_forward());

        assert_eq!(n.back(place(3)).map(|c| c.id.0), Some(2));
        assert_eq!(n.back(place(2)).map(|c| c.query.as_str()), Some("q1"));
        // No-op at the start.
        assert!(!n.can_back(place(1)));
        assert!(n.back(place(1)).is_none());
        assert_eq!(here(&n), Some(1));

        assert!(n.can_forward());
        assert_eq!(n.forward().map(|c| c.id.0), Some(2));
        assert_eq!(n.forward().map(|c| c.id.0), Some(3));
        // No-op at the end.
        assert!(n.forward().is_none());
        assert_eq!(here(&n), Some(3));
    }

    #[test]
    fn a_visit_after_going_back_drops_the_forward_part() {
        let mut n = NavStack::default();
        for id in 1..=3 {
            n.visit(v(id, Direction::EsEn));
        }
        n.back(place(3));
        n.back(place(2));
        assert!(n.visit(v(9, Direction::EsEn)));
        assert_eq!((here(&n), n.len()), (Some(9), 2));
        assert!(!n.can_forward());
        assert_eq!(n.back(place(9)).map(|c| c.id.0), Some(1));
    }

    #[test]
    fn revisiting_the_current_place_pushes_nothing() {
        let mut n = NavStack::default();
        assert!(n.visit(v(1, Direction::EsEn)));
        let mut again = v(1, Direction::EsEn);
        again.query = "other text".into();
        assert!(!n.visit(again));
        assert_eq!(n.len(), 1);
        assert_eq!(n.current().unwrap().query, "q1");
        // The same entry in another direction is another place.
        assert!(n.visit(v(1, Direction::Synonyms)));
        assert_eq!(n.len(), 2);

        // Re-visiting the current place after going back keeps the forward part.
        n.back(Some((EntryId(1), Direction::Synonyms)));
        assert!(!n.visit(v(1, Direction::EsEn)));
        assert!(n.can_forward());
    }

    #[test]
    fn back_first_returns_to_the_current_visit_when_the_screen_shows_something_else() {
        let mut n = NavStack::default();
        n.visit(v(1, Direction::EsEn));
        n.visit(v(2, Direction::EsEn));
        // Typing showed entry 7 (not a visit yet), or nothing at all.
        for shown in [place(7), None] {
            assert!(n.can_back(shown));
            assert_eq!(n.back(shown).map(|c| c.id.0), Some(2));
            assert_eq!(here(&n), Some(2));
        }
        // Only one visit, and something else on screen: back still returns to it.
        let mut one = NavStack::default();
        one.visit(v(1, Direction::EsEn));
        assert!(!one.can_back(place(1)));
        assert!(one.can_back(place(5)));
        assert_eq!(one.back(place(5)).map(|c| c.id.0), Some(1));
    }

    #[test]
    fn the_stack_is_capped() {
        let mut n = NavStack::default();
        for id in 0..(NavStack::CAP as i64 + 10) {
            n.visit(v(id, Direction::EsEn));
        }
        assert_eq!(n.len(), NavStack::CAP);
        assert_eq!(here(&n), Some(NavStack::CAP as i64 + 9));
        let mut shown = n.current().unwrap().id.0;
        let mut steps = 0;
        while let Some(c) = n.back(place(shown)) {
            shown = c.id.0;
            steps += 1;
        }
        assert_eq!((steps, shown), (NavStack::CAP - 1, 10));
    }

    #[test]
    fn debounce_fires_once_after_the_pause() {
        let mut d = Debounce::default();
        assert_eq!(d.poll(0.0), Poll::Idle);
        d.start(1.0);
        let Poll::Wait(w) = d.poll(1.2) else {
            panic!("not pending")
        };
        assert!((w - 0.3).abs() < 1e-9, "{w}");
        // Another keystroke restarts it.
        d.start(1.3);
        assert!(matches!(d.poll(1.7), Poll::Wait(_)));
        assert_eq!(d.poll(1.8), Poll::Fire);
        assert_eq!(d.poll(1.9), Poll::Idle);
        d.start(2.0);
        d.cancel();
        assert_eq!(d.poll(5.0), Poll::Idle);
    }

    #[test]
    fn word_language_picks_the_direction() {
        use Direction::*;
        for cur in Direction::ALL {
            assert_eq!(direction_for(Lang::Es, cur), EsEn);
        }
        assert_eq!(direction_for(Lang::En, EsEn), EnEs);
        assert_eq!(direction_for(Lang::En, EnEs), EnEs);
        assert_eq!(direction_for(Lang::En, Synonyms), Synonyms);
    }
}
