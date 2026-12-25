// =============================================================================
// File: tentaflow-view/src/things.rs
// Purpose: A few things under each other: what each is, how it is doing and what
//          can be done with it. States and buttons of all lines stand in the same
//          columns. For many things, or for looking for one, there is `grid`.
// =============================================================================

use crate::node::{boxed, icon, text, Kind, Node, On, Str};

pub struct Thing<M> {
    key: Str,
    picture: Node<M>,
    name: Str,
    says: Str,
    state: Option<Node<M>>,
    does: Vec<Node<M>>,
    opens: Option<M>,
}

impl<M: Clone + 'static> Thing<M> {
    /// `picture` is a tile or a face; `says` is the one line under the name.
    pub fn new(key: impl Into<Str>, picture: Node<M>, name: impl Into<Str>, says: impl Into<Str>) -> Thing<M> {
        Thing { key: key.into(), picture, name: name.into(), says: says.into(), state: None, does: Vec::new(), opens: None }
    }

    pub fn state(mut self, state: Node<M>) -> Thing<M> {
        self.state = Some(state);
        self
    }

    pub fn does(mut self, does: impl IntoIterator<Item = Node<M>>) -> Thing<M> {
        self.does = does.into_iter().collect();
        self
    }

    /// A press anywhere on the line that is not on one of its buttons.
    pub fn opens(mut self, message: M) -> Thing<M> {
        self.opens = Some(message);
        self
    }

    fn node(self) -> Node<M> {
        let open = self.opens.is_some();
        let name = match self.opens {
            Some(message) => Node::new(Kind::Button, "tv-thing__name").child(text("", self.name)).sends(On::Press, message),
            None => text("tv-thing__name", self.name),
        };
        boxed(if open { "tv-thing is-open" } else { "tv-thing" })
            .key(self.key)
            .attr("role", "listitem")
            .child(self.picture)
            .child(boxed("tv-words").child(name).maybe((!self.says.is_empty()).then(|| text("tv-thing__says", self.says))))
            .child(boxed("tv-thing__state").maybe(self.state))
            .child(boxed("tv-thing__does").all(self.does).maybe(open.then(|| icon("chevron-right"))))
    }
}

pub fn things<M: Clone + 'static>(label: impl Into<Str>, all: impl IntoIterator<Item = Thing<M>>) -> Node<M> {
    boxed("tv-things").attr("role", "list").attr("aria-label", label).all(all.into_iter().map(Thing::node))
}
