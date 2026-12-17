//! The application lifecycle. Every SDK app goes through the same states, in this order:
//!
//! `Launching` (making its window) -> `Running` (on the screen, with the keyboard focus) <-> `Background`
//! (on the screen, another window has the focus) -> `Closing` (the person closed the window, or the app
//! quit: save what must be saved) -> `Ended`. An app that cannot make its window goes from `Launching` to
//! `Ended`. The SDK's runner drives this; an app sees each change once, through `App::lifecycle`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State { Launching, Running, Background, Closing, Ended }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// The window is on the screen.
    Shown,
    /// It took or lost the keyboard focus.
    Focus(bool),
    /// The person closed it, or the app asked to quit.
    Close,
    /// Launch failed, or closing is done.
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lifecycle { state: State }

impl Default for Lifecycle { fn default() -> Self { Self { state: State::Launching } } }

impl Lifecycle {
    pub fn new() -> Self { Self::default() }
    pub fn state(&self) -> State { self.state }
    /// Applies a change; `Some(new state)` if it is one, `None` if the change does not apply now (a focus
    /// notice while launching, anything after the end).
    pub fn apply(&mut self, c: Change) -> Option<State> {
        use State::*;
        let next = match (self.state, c) {
            (Launching, Change::Shown) => Running,
            (Launching, Change::End) => Ended,
            (Running, Change::Focus(false)) => Background,
            (Background, Change::Focus(true)) => Running,
            (Running | Background, Change::Close) => Closing,
            (Closing, Change::End) => Ended,
            _ => return None,
        };
        self.state = next;
        Some(next)
    }
    pub fn alive(&self) -> bool { !matches!(self.state, State::Closing | State::Ended) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_states_in_order() {
        let mut l = Lifecycle::new();
        assert_eq!(l.apply(Change::Focus(true)), None, "no focus before the window is shown");
        assert_eq!(l.apply(Change::Shown), Some(State::Running));
        assert_eq!(l.apply(Change::Focus(true)), None, "already focused");
        assert_eq!(l.apply(Change::Focus(false)), Some(State::Background));
        assert_eq!(l.apply(Change::Focus(true)), Some(State::Running));
        assert_eq!(l.apply(Change::Close), Some(State::Closing));
        assert!(!l.alive());
        assert_eq!(l.apply(Change::Shown), None);
        assert_eq!(l.apply(Change::End), Some(State::Ended));
        assert_eq!(l.apply(Change::Close), None, "nothing after the end");
        let mut f = Lifecycle::new();
        assert_eq!(f.apply(Change::End), Some(State::Ended), "a launch can fail");
    }
}
