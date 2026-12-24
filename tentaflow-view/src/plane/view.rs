// =============================================================================
// File: tentaflow-view/src/plane/view.rs
// Purpose: The window with what is seen in it, the buttons that make it larger,
//          and the small map of all there is.
// =============================================================================

use super::{Plane, PlaneMsg};
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Node, On, Place};

/// The largest the small map is.
const MINI: (f64, f64) = (156.0, 104.0);
/// Below it there is no place for the small map.
const NARROW: f64 = 560.0;

fn button<M: 'static>(glyph: &'static str, says: &'static str, message: M) -> Node<M>
where
    M: Clone,
{
    Node::new(Kind::Button, "tv-plane__tool").attr("aria-label", says).attr("title", says).child(icon(glyph)).sends(On::Press, message)
}

impl Plane {
    /// `inside` lies in the place, with its numbers; `mini` is the outline of the
    /// same for the small map.
    pub fn frame<M: Clone + 'static>(&self, locale: &Locale, class: &str, wrap: impl Fn(PlaneMsg) -> M + Clone + 'static, inside: Vec<Node<M>>, mini: impl FnOnce() -> String) -> Node<M> {
        let (sized, drag, turn) = (wrap.clone(), wrap.clone(), wrap.clone());
        let class = format!("tv-plane {class}{}{}", if self.glides { " is-gliding" } else { "" }, if self.held.is_some() { " is-held" } else { "" });
        boxed(class)
            .key("plane")
            .attr_if(self.is_whole(), "wheel", "page")
            .attr("pans", "")
            .on(On::Resize, move |event| Some(sized(PlaneMsg::Sized(event.width, event.height))))
            .on(On::Drag, move |event| Some(drag(PlaneMsg::Drag { phase: event.phase, dx: event.dx, dy: event.dy })))
            .on(On::Zoom, move |event| Some(turn(PlaneMsg::Turn { grow: event.grow, dx: event.dx, dy: event.dy, x: event.in_x, y: event.in_y })))
            .child(
                // Alone, so that nothing else is asked about its look when it moves.
                boxed("tv-plane__ground")
                    .attr("aria-hidden", "true")
                    .place(Place::Var("--px", format!("{:.1}px", self.x)))
                    .place(Place::Var("--py", format!("{:.1}px", self.y)))
                    .place(Place::Var("--gap", format!("{:.2}px", 26.0 * self.zoom.clamp(0.6, 1.6)))),
            )
            .child(boxed("tv-plane__sheet").key("sheet").place(Place::X(self.x)).place(Place::Y(self.y)).place(Place::Scale(self.zoom)).all(inside))
            .maybe(self.mini(locale, wrap.clone(), mini))
            .child(
                boxed("tv-plane__tools")
                    .attr("role", "group")
                    .attr("aria-label", locale.t("plane.tools"))
                    .child(button("minus", locale.t("plane.smaller"), wrap(PlaneMsg::Nearer(false))))
                    .child(
                        Node::new(Kind::Button, "tv-plane__tool tv-plane__share")
                            .attr("title", locale.t("plane.whole"))
                            .child(text("", format!("{}%", (self.zoom * 100.0).round())))
                            .sends(On::Press, wrap(PlaneMsg::Whole)),
                    )
                    .child(button("add", locale.t("plane.larger"), wrap(PlaneMsg::Nearer(true))))
                    .child(button("fit", locale.t("plane.fit"), wrap(PlaneMsg::Fit))),
            )
    }

    fn mini<M: 'static>(&self, locale: &Locale, wrap: impl Fn(PlaneMsg) -> M + Clone + 'static, outline: impl FnOnce() -> String) -> Option<Node<M>> {
        if self.wide < NARROW || self.all.is_none() || self.is_whole() {
            return None;
        }
        let all = self.charted();
        let scale = (MINI.0 / all.wide()).min(MINI.1 / all.high());
        let (wide, high) = ((all.wide() * scale).max(28.0), (all.high() * scale).max(28.0));
        let window = self.window();
        let part = |x: f64, y: f64| (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
        let to = wrap.clone();
        Some(
            boxed("tv-plane__mini")
                .key("mini")
                .place(Place::W(wide))
                .place(Place::H(high))
                .attr("aria-hidden", "true")
                .attr("title", locale.t("plane.mini"))
                .leaves(200)
                .on(On::Press, move |event| {
                    let (x, y) = part(event.in_x / event.width.max(1.0), event.in_y / event.height.max(1.0));
                    Some(wrap(PlaneMsg::Mini { x, y, glides: true }))
                })
                .on(On::Drag, move |event| {
                    let (x, y) = part(event.in_x / event.width.max(1.0), event.in_y / event.height.max(1.0));
                    Some(to(PlaneMsg::Mini { x, y, glides: false }))
                })
                .child(
                    Node::new(Kind::Drawing, "tv-draw")
                        .attr("viewBox", format!("{:.0} {:.0} {:.0} {:.0}", all.x0, all.y0, all.wide(), all.high()))
                        .child(Node::new(Kind::Path, "tv-plane__dots").place(Place::Shape { path: outline(), seen: false })),
                )
                .child(
                    boxed("tv-plane__window")
                        .place(Place::X((window.x0 - all.x0) * scale))
                        .place(Place::Y((window.y0 - all.y0) * scale))
                        .place(Place::W(window.wide() * scale))
                        .place(Place::H(window.high() * scale)),
                ),
        )
    }
}
