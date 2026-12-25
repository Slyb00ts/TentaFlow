// =============================================================================
// File: tentaflow-view/src/live.rs
// Purpose: Keeps what is on the screen equal to the last `view` with as few
//          changes as possible. `Surface` is the only thing a new way of
//          drawing (wgpu) has to provide.
// =============================================================================

use std::collections::HashMap;

use crate::node::{Event, Handler, Key, Kind, Node, On, Place, Still, Str};

/// The screen. Every node has a number given by `Live`; numbers of removed nodes
/// are used again.
pub trait Surface {
    fn create(&mut self, id: u32, kind: Kind);
    fn text(&mut self, id: u32, text: &str);
    fn class(&mut self, id: u32, class: &str);
    fn attr(&mut self, id: u32, name: &'static str, value: Option<&str>);
    fn place(&mut self, id: u32, place: &Place);
    fn unplace(&mut self, id: u32, slot: &'static str);
    fn listen(&mut self, id: u32, on: On);
    fn insert(&mut self, parent: Option<u32>, id: u32, before: Option<u32>);
    /// Takes the node away with everything in it, after `leave_ms` of fading.
    fn remove(&mut self, id: u32, leave_ms: u16);
    /// The number is free; called for every node of a removed branch.
    fn free(&mut self, id: u32);
    /// This is all there is in the node; for a screen that lets somebody else
    /// write on it.
    fn whole(&mut self, _id: u32, _text: Option<&str>, _children: &[u32]) {}
}

struct Spot<M> {
    parent: Option<u32>,
    kind: Kind,
    key: Option<Key>,
    class: std::borrow::Cow<'static, str>,
    text: Option<Str>,
    attrs: Vec<(&'static str, Str)>,
    places: Vec<Place>,
    on: Vec<(On, Handler<M>)>,
    children: Vec<u32>,
    still: Option<Still<M>>,
    leave_ms: u16,
}

pub struct Live<M> {
    spots: Vec<Option<Spot<M>>>,
    free: Vec<u32>,
    root: Option<u32>,
}

impl<M: 'static> Default for Live<M> {
    fn default() -> Self {
        Live {
            spots: Vec::new(),
            free: Vec::new(),
            root: None,
        }
    }
}

impl<M: 'static> Live<M> {
    pub fn show(&mut self, node: Node<M>, surface: &mut impl Surface) {
        match self.root {
            Some(root) if self.fits(root, &node) => self.patch(root, node, surface),
            old => {
                if let Some(old) = old {
                    self.drop_branch(old, surface);
                }
                let id = self.create(None, node, surface);
                surface.insert(None, id, None);
                self.root = Some(id);
            }
        }
    }

    pub fn clear(&mut self, surface: &mut impl Surface) {
        if let Some(root) = self.root.take() {
            self.drop_branch(root, surface);
        }
    }

    /// Offers the event to the node and then to its parents, until one answers.
    /// It does not leave an overlay: what happens there is not a matter of the
    /// thing it lies over.
    pub fn answer(&self, id: u32, on: On, mut event: Event) -> Option<M> {
        let mut at = Some(id);
        while let Some(now) = at {
            let spot = self.spots.get(now as usize)?.as_ref()?;
            event.own = now == id;
            for (_, handler) in spot.on.iter().filter(|(kind, _)| *kind == on) {
                if let Some(message) = handler(&event) {
                    return Some(message);
                }
            }
            if spot.kind == Kind::Overlay {
                return None;
            }
            at = spot.parent;
        }
        None
    }

    /// The node a drag that begins here belongs to. A button or a field on the
    /// way keeps the press for itself.
    pub fn dragged(&self, id: u32) -> Option<u32> {
        let mut at = Some(id);
        while let Some(now) = at {
            let spot = self.spots.get(now as usize)?.as_ref()?;
            if spot.on.iter().any(|(kind, _)| *kind == On::Drag) {
                return Some(now);
            }
            if matches!(spot.kind, Kind::Button | Kind::Field | Kind::Area | Kind::Overlay) {
                return None;
            }
            at = spot.parent;
        }
        None
    }

    /// The nodes a finger that begins here could move, though it began on a button.
    pub fn under_finger(&self, id: u32) -> impl Iterator<Item = u32> + '_ {
        let spot = |id: u32| self.spots.get(id as usize)?.as_ref();
        let up = std::iter::successors(Some(id), move |now| spot(*now).filter(|spot| !matches!(spot.kind, Kind::Field | Kind::Area | Kind::Overlay))?.parent);
        up.filter(move |now| spot(*now).is_some_and(|spot| spot.on.iter().any(|(kind, _)| *kind == On::Drag)))
    }

    /// The one a drag goes to when this one gives it up.
    pub fn dragged_beyond(&self, id: u32) -> Option<u32> {
        self.dragged(self.spots.get(id as usize)?.as_ref()?.parent?)
    }

    /// Tells the surface what the branch is made of, after somebody else wrote in it.
    pub fn mend(&self, id: u32, surface: &mut impl Surface) {
        let mut branch = vec![id];
        while let Some(id) = branch.pop() {
            if let Some(spot) = self.spots.get(id as usize).and_then(Option::as_ref) {
                surface.whole(id, spot.text.as_deref(), &spot.children);
                branch.extend(&spot.children);
            }
        }
    }

    pub fn kind(&self, id: u32) -> Option<Kind> {
        self.spots.get(id as usize)?.as_ref().map(|spot| spot.kind)
    }

    /// The overlay the node lies in, or is.
    pub fn overlay(&self, id: u32) -> Option<u32> {
        let mut at = Some(id);
        while let Some(now) = at {
            let spot = self.spots.get(now as usize)?.as_ref()?;
            if spot.kind == Kind::Overlay {
                return Some(now);
            }
            at = spot.parent;
        }
        None
    }

    /// The nearest node, itself or above, that listens for `on`.
    pub fn listener(&self, id: u32, on: On) -> Option<u32> {
        let mut at = Some(id);
        while let Some(id) = at {
            let spot = self.spots.get(id as usize)?.as_ref()?;
            if spot.on.iter().any(|(kind, _)| *kind == on) {
                return Some(id);
            }
            at = spot.parent;
        }
        None
    }

    /// Another child of the same parent, by its key.
    pub fn beside(&self, id: u32, key: &Key) -> Option<u32> {
        let parent = self.spots.get(id as usize)?.as_ref()?.parent?;
        let named = |id: &&u32| self.spots[**id as usize].as_ref().is_some_and(|spot| spot.key.as_ref() == Some(key));
        self.spots[parent as usize].as_ref()?.children.iter().find(named).copied()
    }

    pub fn find(&self, key: &Key) -> Option<u32> {
        self.spots
            .iter()
            .position(|spot| spot.as_ref().is_some_and(|spot| spot.key.as_ref() == Some(key)))
            .map(|at| at as u32)
    }

    fn fits(&self, id: u32, node: &Node<M>) -> bool {
        self.spots[id as usize]
            .as_ref()
            .is_some_and(|spot| spot.kind == node.kind && spot.key == node.key)
    }

    fn spot(&mut self, id: u32) -> &mut Spot<M> {
        self.spots[id as usize].as_mut().expect("a live node")
    }

    fn create(&mut self, parent: Option<u32>, node: Node<M>, surface: &mut impl Surface) -> u32 {
        let id = self.free.pop().unwrap_or_else(|| {
            self.spots.push(None);
            self.spots.len() as u32 - 1
        });
        surface.create(id, node.kind);
        if !node.class.is_empty() {
            surface.class(id, &node.class);
        }
        for (name, value) in &node.attrs {
            surface.attr(id, name, Some(value));
        }
        for place in &node.places {
            surface.place(id, place);
        }
        for (on, _) in &node.on {
            surface.listen(id, *on);
        }
        if let Some(text) = &node.text {
            surface.text(id, text);
        }
        let children = node.still.as_ref().map_or(node.children, Still::children);
        self.spots[id as usize] = Some(Spot {
            parent,
            kind: node.kind,
            key: node.key,
            class: node.class,
            text: node.text,
            attrs: node.attrs,
            places: node.places,
            on: node.on,
            children: Vec::new(),
            still: node.still,
            leave_ms: node.leave_ms,
        });
        let children: Vec<u32> = children
            .into_iter()
            .map(|child| {
                let child = self.create(Some(id), child, surface);
                surface.insert(Some(id), child, None);
                child
            })
            .collect();
        self.spot(id).children = children;
        id
    }

    fn patch(&mut self, id: u32, node: Node<M>, surface: &mut impl Surface) {
        let spot = self.spots[id as usize].as_mut().expect("a live node");
        if spot.class != node.class {
            surface.class(id, &node.class);
            spot.class = node.class;
        }
        if spot.text != node.text {
            surface.text(id, node.text.as_deref().unwrap_or(""));
            spot.text = node.text;
        }
        if spot.attrs != node.attrs {
            for (name, _) in &spot.attrs {
                if !node.attrs.iter().any(|(other, _)| other == name) {
                    surface.attr(id, name, None);
                }
            }
            for (name, value) in &node.attrs {
                if !spot.attrs.iter().any(|(other, had)| other == name && had == value) {
                    surface.attr(id, name, Some(value));
                }
            }
            spot.attrs = node.attrs;
        }
        if spot.places != node.places {
            for old in &spot.places {
                if !node.places.iter().any(|new| new.slot() == old.slot()) {
                    surface.unplace(id, old.slot());
                }
            }
            for new in &node.places {
                if !spot.places.contains(new) {
                    surface.place(id, new);
                }
            }
            spot.places = node.places;
        }
        for (on, _) in &node.on {
            if !spot.on.iter().any(|(had, _)| had == on) {
                surface.listen(id, *on);
            }
        }
        spot.on = node.on;
        spot.leave_ms = node.leave_ms;
        let new = match &node.still {
            Some(still) if spot.still.as_ref().is_some_and(|own| own.mark == still.mark) => return,
            Some(still) => still.children(),
            None => node.children,
        };
        spot.still = node.still;
        let old = std::mem::take(&mut spot.children);
        let children = self.patch_children(id, old, new, surface);
        self.spot(id).children = children;
    }

    fn patch_children(
        &mut self,
        parent: u32,
        old: Vec<u32>,
        new: Vec<Node<M>>,
        surface: &mut impl Surface,
    ) -> Vec<u32> {
        // The usual case first: the same children in the same order.
        if old.len() == new.len() && old.iter().zip(&new).all(|(id, node)| self.fits(*id, node)) {
            for (id, node) in old.iter().zip(new) {
                self.patch(*id, node, surface);
            }
            return old;
        }

        let mut keyed: HashMap<Key, u32> = HashMap::new();
        let mut plain: Vec<u32> = Vec::new();
        // Two children with one key are a mistake of the control, not a reason to
        // leave one of them on the screen for good.
        let mut twins: Vec<u32> = Vec::new();
        for id in &old {
            match self.spots[*id as usize].as_ref().and_then(|spot| spot.key.clone()) {
                Some(key) => {
                    twins.extend(keyed.insert(key, *id));
                }
                None => plain.push(*id),
            }
        }
        plain.reverse();

        // Which old node every new one takes over, before anything is touched.
        let mut taken: Vec<Option<u32>> = Vec::with_capacity(new.len());
        for node in &new {
            let found = match &node.key {
                Some(key) => keyed.remove(key),
                None => plain.iter().rposition(|id| self.fits(*id, node)).map(|at| plain.remove(at)),
            };
            taken.push(match found {
                Some(id) if self.fits(id, node) => Some(id),
                Some(id) => {
                    plain.push(id);
                    None
                }
                None => None,
            });
        }
        for id in keyed.into_values().chain(plain).chain(twins) {
            self.drop_branch(id, surface);
        }

        let mut standing: Vec<u32> = old.into_iter().filter(|id| taken.contains(&Some(*id))).collect();
        let mut children = Vec::with_capacity(new.len());
        for (at, (node, id)) in new.into_iter().zip(taken).enumerate() {
            let id = match id {
                Some(id) => {
                    self.patch(id, node, surface);
                    id
                }
                None => self.create(Some(parent), node, surface),
            };
            if standing.get(at) != Some(&id) {
                if let Some(from) = standing.iter().position(|other| *other == id) {
                    standing.remove(from);
                }
                surface.insert(Some(parent), id, standing.get(at).copied());
                standing.insert(at.min(standing.len()), id);
            }
            children.push(id);
        }
        children
    }

    fn drop_branch(&mut self, id: u32, surface: &mut impl Surface) {
        let leave = self.spots[id as usize].as_ref().map_or(0, |spot| spot.leave_ms);
        surface.remove(id, leave);
        let mut branch = vec![id];
        while let Some(id) = branch.pop() {
            if let Some(spot) = self.spots[id as usize].take() {
                branch.extend(spot.children);
                surface.free(id);
                self.free.push(id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::{boxed, text, Look};
    use crate::paper::{redraws, Paper};

    struct Dice(u32);

    impl Dice {
        fn of(&mut self, below: u32) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0 % below
        }
    }

    /// A tree nobody thought of: some children have keys, some do not, and now
    /// and then two have the same one.
    fn wild(dice: &mut Dice, deep: u32) -> Node<()> {
        let mut node = match dice.of(4) {
            0 => text("said", format!("t{}", dice.of(3))),
            1 => Node::new(Kind::Button, "pressed"),
            _ => boxed(if dice.of(2) == 0 { "a" } else { "b" }),
        };
        if dice.of(2) == 0 {
            node = node.attr("title", dice.of(3).to_string());
        }
        if dice.of(3) == 0 {
            node = node.place(Place::Y(f64::from(dice.of(4))));
        }
        if node.text.is_none() && deep < 4 {
            if dice.of(3) == 0 {
                return node.all((0..dice.of(5)).map(|_| wild(dice, deep + 1)).collect::<Vec<_>>()).still();
            }
            for _ in 0..dice.of(6) {
                let child = wild(dice, deep + 1);
                node = node.child(if dice.of(3) > 0 { child.key(u64::from(dice.of(7))) } else { child });
            }
        }
        node
    }

    #[test]
    fn what_was_not_touched_is_not_made_again_wherever_it_stands() {
        let look = Look::<u8>::default();
        let made = std::cell::Cell::new(0);
        let part = |says: &str| {
            look.of((), || {
                made.set(made.get() + 1);
                boxed("part").child(text("own", says)).child(Node::new(Kind::Button, "go").key("go").attr("id", "go").sends(On::Press, 1u8)).still()
            })
        };
        let (mut live, mut paper) = (Live::default(), Paper::default());
        live.show(boxed("a").child(part("one").named("x").map(|own| own + 1)), &mut paper);
        paper.touched = 0;
        live.show(boxed("a").child(part("two").named("x").map(|own| own + 1)), &mut paper);
        assert_eq!((made.get(), paper.touched), (1, 0), "nobody touched it");

        // Another name before its names, and another wrap, are seen.
        live.show(boxed("a").child(part("two").named("y").map(|own| own + 1)), &mut paper);
        assert_eq!(paper.attr(paper.having("go")[0], "id"), "y/go");
        live.show(boxed("a").child(part("two").named("y").map(|own| own + 2)), &mut paper);
        assert_eq!(live.answer(paper.having("go")[0], On::Press, Event::default()), Some(3));
        for add in [5, 6] {
            live.show(boxed("a").child(part("two").named("y").map(move |own| own + add)), &mut paper);
            assert_eq!(live.answer(paper.having("go")[0], On::Press, Event::default()), Some(1 + add), "a wrap that holds something");
        }
        for add in [7, 8] {
            live.show(boxed("a").child(part("two").named("y").map_for(add, move |own| own + add)), &mut paper);
            assert_eq!(live.answer(paper.having("go")[0], On::Press, Event::default()), Some(1 + add), "a wrap told by what it holds");
        }

        // The branch it stood in is gone, and in the new one it is all there; more
        // may be put beside what it has.
        live.show(boxed("a").child(boxed("b").key("other").child(part("two").child(text("last", "end")))), &mut paper);
        assert_eq!((paper.words(paper.having("part")[0]), made.get()), ("one end".to_owned(), 1));
        live.show(boxed("a").child(boxed("b").key("other").child(part("two"))), &mut paper);
        assert_eq!(paper.words(paper.having("part")[0]), "one");
    }

    #[test]
    fn whatever_is_shown_next_is_what_is_on_the_screen() {
        for seed in 1..400u32 {
            let trees: Vec<_> = (0..12u32).map(|step| move || wild(&mut Dice(seed * 7919 + step * 31 + 1), 0)).collect();
            redraws(trees);
        }
    }

    #[test]
    fn a_row_that_moves_is_moved_and_not_made_again() {
        let list = |order: &[u64]| boxed::<()>("list").all(order.iter().map(|at| boxed("row").key(*at).child(text("", at.to_string()))));
        let (mut live, mut paper) = (Live::default(), Paper::default());
        live.show(list(&[1, 2, 3, 4, 5]), &mut paper);
        paper.touched = 0;
        live.show(list(&[1, 2, 3, 4, 5]), &mut paper);
        assert_eq!(paper.touched, 0, "the same thing twice changes nothing");
        live.show(list(&[5, 1, 2, 3, 4]), &mut paper);
        assert!(paper.touched <= 5, "one row moved, {} changes", paper.touched);
        let first = paper.having("row")[0];
        assert_eq!(paper.words(first), "5");
    }

    #[test]
    fn an_event_goes_up_to_the_first_that_answers_but_not_out_of_an_overlay() {
        let (mut live, mut paper) = (Live::default(), Paper::default());
        let menu = Node::new(Kind::Overlay, "menu").child(text("inside", "x"));
        live.show(boxed("out").sends(On::Press, "out").child(boxed("in").on(On::Press, |event| event.shift.then_some("in")).child(text("leaf", "y"))).child(menu), &mut paper);
        let leaf = paper.having("leaf")[0];
        assert_eq!(live.answer(leaf, On::Press, Event { shift: true, ..Event::default() }), Some("in"));
        assert_eq!(live.answer(leaf, On::Press, Event::default()), Some("out"));
        assert_eq!(live.answer(paper.having("inside")[0], On::Press, Event::default()), None);
    }
}
