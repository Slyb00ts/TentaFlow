// =============================================================================
// File: tentaflow-console/src/screen.rs
// Purpose: A screen of the program: a control that is also told what happens
//          around it. The program holds it from the first time somebody goes
//          there to the end of the session, so nothing on it is lost by looking
//          at another one.
// =============================================================================

use std::rc::Rc;

use tentaflow_protocol::message_body::AuthMeResponse;
use tentaflow_view::{Control, Cx, Locale, Str};

use crate::link::Server;

/// What a new screen is made of.
pub struct Of {
    pub server: Server,
    pub me: Rc<AuthMeResponse>,
    pub locale: Locale,
    /// The address it is opened at, with what stands after its name:
    /// `tentaquant?instance=lab`.
    pub address: Str,
}

/// It can tell the program `go`, with the `address` of another screen.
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

    /// The person got a right, or lost one.
    fn is(&mut self, _me: &Rc<AuthMeResponse>, cx: &mut Cx<Self::Msg>) {
        cx.draw = false;
    }

    /// Somebody waits here for something, such as an answer: they are at the
    /// computer, though they touch nothing.
    fn holds(&self) -> bool {
        false
    }

    /// The session is over: what has to be kept is kept now.
    fn leaves(&mut self, _cx: &mut Cx<Self::Msg>) {}
}
