// ============ File: fragment.rs - Forward server-built components without expanding their trees in client.wasm ============

use minicbor::{encode::Write, Encode, Encoder};
use tentaflow_sdk_spec::protocol::ui::component::Component;

/// A component built locally or returned by a `#[server]` function.
/// Use it when the client decides where and when to display a reply,
/// while the server owns all bindings and handlers of the component.
/// The host decodes and validates the whole tree in `checkRender`.
#[derive(Clone, PartialEq)]
pub struct SlotFragment(Source);

#[derive(Clone, PartialEq)]
enum Source {
    Local(Component),
    #[cfg(any(feature = "client", test))]
    Server(std::rc::Rc<[u8]>),
}

impl From<Component> for SlotFragment {
    fn from(component: Component) -> Self {
        Self(Source::Local(component))
    }
}

impl<C> Encode<C> for SlotFragment {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        match &self.0 {
            Source::Local(component) => component.encode(e, ctx),
            #[cfg(any(feature = "client", test))]
            Source::Server(bytes) => e
                .writer_mut()
                .write_all(bytes)
                .map_err(minicbor::encode::Error::write),
        }
    }
}

#[cfg(any(feature = "client", test))]
impl<'b, C> minicbor::Decode<'b, C> for SlotFragment {
    fn decode(d: &mut minicbor::Decoder<'b>, _: &mut C) -> Result<Self, minicbor::decode::Error> {
        // decode_exact checks canonical CBOR before dispatch. Take exactly one
        // map so the fragment cannot supply other fields of the slot envelope.
        if d.datatype()? != minicbor::data::Type::Map {
            return Err(minicbor::decode::Error::message("expected a component map"));
        }
        let start = d.position();
        d.skip()?;
        Ok(Self(Source::Server(d.input()[start..d.position()].into())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_fn::decode_exact;
    use crate::ui_v1::{SlotContent, Spacer, SpacerAxis, Spacing};

    #[test]
    fn deferred_component_preserves_the_slot_boundary_and_host_checks() {
        let component = Spacer {
            size: Spacing::Sm,
            axis: SpacerAxis::Both,
        }
        .into_component("gap")
        .unwrap();
        let reply = minicbor::to_vec(SlotFragment::from(component.clone())).unwrap();
        let slot = |fragment: SlotFragment| {
            minicbor::to_vec(SlotContent {
                addon_id: "a".into(),
                panel_id: "p".into(),
                panel_epoch: 7,
                slot_id: "left".into(),
                fragment,
                state_overlay: None,
            })
            .unwrap()
        };
        let encoded = slot(decode_exact(&reply).unwrap());
        assert_eq!(encoded, slot(component.clone().into()));
        let checked = decode_exact::<SlotContent>(&encoded).unwrap();
        assert_eq!(checked.fragment, component);

        // A second value cannot provide an overlay. A malformed component
        // inside a canonical map still fails the host's typed decoder.
        let mut extra = reply;
        extra.push(0x05);
        assert!(decode_exact::<SlotFragment>(&extra).is_err());
        let invalid = decode_exact::<SlotFragment>(&[0xa0]).unwrap();
        assert!(decode_exact::<SlotContent>(&slot(invalid)).is_err());
    }
}
