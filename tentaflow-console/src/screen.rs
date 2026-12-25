// =============================================================================
// File: tentaflow-console/src/screen.rs
// Purpose: A screen of the program: a control that is also told what happens
//          around it. The program holds it from the first time somebody goes
//          there to the end of the session, so nothing on it is lost by looking
//          at another one.
// =============================================================================

use tentaflow_view::{Control, Cx, Locale};

pub trait Screen: Control {
    /// It is there; now it can ask the server. Said once.
    fn begin(&mut self, _cx: &mut Cx<Self::Msg>) {}

    /// Another language.
    fn speaks(&mut self, locale: Locale, cx: &mut Cx<Self::Msg>);

    /// The server cannot be reached now.
    fn away(&mut self, _cx: &mut Cx<Self::Msg>) {}

    /// It can be again, and the same person is still signed in.
    fn back(&mut self, _cx: &mut Cx<Self::Msg>) {}

    /// Somebody looks at another screen, or comes to this one again.
    fn seen(&mut self, _is_seen: bool, _cx: &mut Cx<Self::Msg>) {}

    /// The session is over: what has to be kept is kept now.
    fn leaves(&mut self, _cx: &mut Cx<Self::Msg>) {}
}
