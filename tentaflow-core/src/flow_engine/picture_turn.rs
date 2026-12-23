// ===== File: flow_engine/picture_turn.rs - a question with a picture in a flow that reads text =====
//
// The trigger opens only the ports of what came in, so a picture reaches a flow
// that wires its `image` port. Most flows wire `text` alone: a picture sent with a
// question would start nothing there. In such a flow the picture belongs to the
// question, as one message of the person: the text goes the way it always goes,
// and the model that answers gets the picture with it.

use crate::flow_engine::envelope::{ChatMessage, ChatRole, FlowEnvelope, FlowValue, MessagePart};
use crate::flow_engine::types::FlowDefinition;

/// Blocks that hand the messages of the conversation to a model.
const ANSWERING: [&str; 2] = ["agent", "llm"];

/// How a flow takes a picture that came with a question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Way {
    /// The flow has blocks of its own for pictures.
    OwnBlocks,
    /// The picture goes with the question to the model that answers it.
    WithQuestion,
    /// No model of the flow would get the picture.
    Unread,
}

pub(crate) fn way(flow: &FlowDefinition) -> Way {
    let of_type = |id: &str| {
        let node = flow.nodes.iter().find(|node| node.id == id);
        node.map_or("", |node| node.node_type.as_str())
    };
    let wired = |port: &str| {
        flow.edges
            .iter()
            .any(|edge| edge.from_port == port && of_type(&edge.from) == "trigger")
    };
    if wired("image") {
        Way::OwnBlocks
    } else if wired("text")
        && flow
            .nodes
            .iter()
            .any(|node| ANSWERING.contains(&node.node_type.as_str()))
    {
        Way::WithQuestion
    } else {
        Way::Unread
    }
}

/// Makes the picture `initial` starts with a part of the question, when that is
/// how `flow` takes one.
pub(crate) fn join(flow: &FlowDefinition, initial: &mut FlowEnvelope) {
    let FlowValue::Image { blob_ref, .. } = &initial.payload else {
        return;
    };
    if way(flow) != Way::WithQuestion {
        return;
    }
    let picture = MessagePart::Image {
        blob_ref: blob_ref.clone(),
        detail: "auto".into(),
    };
    let messages = &mut initial.context.messages;
    let asked = messages.iter().rposition(|m| m.role == ChatRole::User);
    let question = asked.map_or_else(String::new, |at| messages[at].text_or_default());
    let text = (!question.trim().is_empty()).then(|| MessagePart::Text {
        text: question.clone(),
    });
    let said = ChatMessage::user_multimodal(text.into_iter().chain([picture]).collect());
    match asked {
        Some(at) => messages[at] = said,
        None => messages.push(said),
    }
    initial.payload = FlowValue::Text(question);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::blob_store::BlobRef;
    use crate::flow_engine::node_adapters::llm::LlmNodeAdapter;

    fn flow(json: serde_json::Value) -> FlowDefinition {
        serde_json::from_value(json).unwrap()
    }

    fn answers_text(block: &str) -> FlowDefinition {
        flow(serde_json::json!({
            "nodes": [{"id": "t", "type": "trigger"}, {"id": "m", "type": block}, {"id": "o", "type": "output"}],
            "edges": [
                {"from_node": "t", "to_node": "m", "from_port": "text", "data_type": "text"},
                {"from_node": "m", "to_node": "o"},
            ],
        }))
    }

    fn asked(question: &str) -> FlowEnvelope {
        let mut envelope = FlowEnvelope::with_payload(FlowValue::Image {
            blob_ref: BlobRef {
                id: "temporary-1".into(),
                mime: "image/png".into(),
                ..Default::default()
            },
            mime: "image/png".into(),
            dims: None,
        });
        envelope.context.messages = vec![
            ChatMessage::user("before"),
            ChatMessage::assistant("answer"),
            ChatMessage::user(question),
        ];
        envelope
    }

    #[test]
    fn a_picture_joins_the_question_of_a_flow_that_reads_text() {
        let mut envelope = asked("what is on the label?");
        join(&answers_text("agent"), &mut envelope);

        assert_eq!(envelope.payload.as_text(), Some("what is on the label?"));
        assert_eq!(envelope.context.messages.len(), 3);
        let said = &envelope.context.messages[2];
        assert_eq!(said.text_or_default(), "what is on the label?");
        assert!(matches!(
            &said.content,
            crate::flow_engine::envelope::ChatMessageContent::Parts(parts)
                if matches!(&parts[..], [MessagePart::Text { .. }, MessagePart::Image { blob_ref, .. }] if blob_ref.id == "temporary-1")
        ));
        // The model block must not add the question once more without the picture.
        let prior = &envelope.context.messages;
        assert_eq!(LlmNodeAdapter::payload_user_message(&envelope, prior), None);
    }

    #[test]
    fn a_flow_with_blocks_for_pictures_or_without_a_model_is_left_as_it_is() {
        let own = flow(serde_json::json!({
            "nodes": [{"id": "t", "type": "trigger"}, {"id": "v", "type": "vision_llm"}],
            "edges": [{"from_node": "t", "to_node": "v", "from_port": "image", "data_type": "image"}],
        }));
        let without_model = answers_text("memory");
        assert_eq!(way(&own), Way::OwnBlocks);
        assert_eq!(way(&without_model), Way::Unread);
        for flow in [own, without_model] {
            let mut envelope = asked("question");
            join(&flow, &mut envelope);
            assert!(matches!(envelope.payload, FlowValue::Image { .. }));
            assert_eq!(
                envelope.context.messages,
                asked("question").context.messages
            );
        }
    }
}
