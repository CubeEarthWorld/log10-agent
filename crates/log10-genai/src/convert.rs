//! A kernel `Request` as a genai `ChatRequest` for the OpenAI formats, without the Host
//! (extensions §8.1). The head of the body (tools, caps, reasoning, cache keys) is not built
//! here: the caller merges it in from the own encoder through `extra_body`, so both wires share
//! one source of those facts (§6.1). Anthropic bodies are the own encoder's blocks as they are
//! (`chat::GenaiModel`), so they need no conversion here.

use genai::chat::{ChatMessage, ChatRequest, ChatRole, ContentPart, ToolCall, ToolResponse};
use log10_kernel::project::{Message, Part, Request, Role};
use log10_proto::{Blob, Speaker};
use serde_json::Value;

/// The OpenAI formats genai builds the messages of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wire {
    Chat,
    Responses,
}

/// A blob's body, as the Host's `Resolve`.
pub type Resolve<'a> = &'a (dyn Fn(&Blob) -> Option<&'a [u8]> + 'a);

/// The `<from .../>` header a non-Operator message starts with, and its own text escaped so it
/// cannot imitate one (the same rule as the own encoder's `view`).
fn texts_of(m: &Message) -> Vec<String> {
    let esc = |x: &str| {
        x.replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;")
    };
    let head = match &m.from {
        None | Some(Speaker::Operator { .. }) => None,
        Some(Speaker::Party { id }) => Some(format!("<from party=\"{}\"/>", esc(&id.0))),
        Some(Speaker::Agent { from }) => Some(format!("<from agent=\"{}\"/>", esc(from))),
        Some(Speaker::System { from }) => Some(format!("<from system=\"{}\"/>", esc(from))),
    };
    let tagged = head.is_some();
    let own = m.parts.iter().filter_map(move |p| match p {
        Part::Text(t) if tagged => Some(t.replace("<from", "&lt;from")),
        Part::Text(t) => Some(t.clone()),
        _ => None,
    });
    head.into_iter()
        .chain(own)
        .filter(|t| !t.is_empty())
        .collect()
}

fn body(resolve: Resolve<'_>, b: &Blob) -> String {
    resolve(b)
        .map(|v| String::from_utf8_lossy(v).into_owned())
        .unwrap_or_default()
}

/// The request as genai's typed parts. A message's texts are one text on Chat (joined with
/// `\n`, as the own wire does; genai would join with `\n\n`). `reasoning_content` is replayed
/// on Chat only when `replay`. Arguments that are not JSON (cut at the output limit) go as their
/// text. Attachments are not converted: a request with one is the caller's to refuse.
pub fn chat_request(wire: Wire, req: &Request, resolve: Resolve<'_>, replay: bool) -> ChatRequest {
    let mut out = Vec::new();
    for m in &req.messages {
        let texts = texts_of(m);
        let mut parts: Vec<ContentPart> = Vec::new();
        match wire {
            Wire::Chat if !texts.is_empty() => parts.push(ContentPart::from_text(texts.join("\n"))),
            Wire::Chat => {}
            Wire::Responses => parts.extend(texts.into_iter().map(ContentPart::from_text)),
        }
        for p in &m.parts {
            match p {
                Part::Text(_) | Part::Attachment { .. } => {}
                Part::Reasoning(b) => {
                    let Ok(v) = serde_json::from_slice::<Value>(resolve(b).unwrap_or_default())
                    else {
                        continue;
                    };
                    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default();
                    match wire {
                        Wire::Chat if replay && !s("reasoning_content").is_empty() => parts.push(
                            ContentPart::ReasoningContent(s("reasoning_content").to_owned()),
                        ),
                        Wire::Responses if s("type") == "reasoning" => parts.push(
                            ContentPart::ThoughtSignature(s("encrypted_content").to_owned()),
                        ),
                        _ => {}
                    }
                }
                Part::Call(c) => parts.push(ContentPart::ToolCall(ToolCall {
                    call_id: c.id.0.clone(),
                    fn_name: c.tool.clone(),
                    fn_arguments: serde_json::from_str(&c.args.0)
                        .unwrap_or_else(|_| Value::String(c.args.0.clone())),
                    thought_signatures: None,
                })),
                Part::Result { call, body: b, .. } => parts.push(ContentPart::ToolResponse(
                    ToolResponse::new(call.0.clone(), body(resolve, b)),
                )),
            }
        }
        if parts.is_empty() {
            continue;
        }
        let role = match m.role {
            Role::User => ChatRole::User,
            Role::Assistant => ChatRole::Assistant,
            Role::Tool => ChatRole::Tool,
        };
        out.push(ChatMessage::new(role, parts));
    }
    ChatRequest::from_messages(out).with_system(req.system.clone())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;
    use log10_proto::{Call, CallId, Json, Outcome, PartyId};

    fn req() -> (Request, Blob) {
        let b = Blob([1; 32]);
        let party = Some(Speaker::Party {
            id: PartyId("p\"".into()),
        });
        let call = Call {
            id: CallId("c".into()),
            tool: "t".into(),
            args: Json("{\"a\":".into()),
        };
        let texts = vec![Part::Text("a <from x".into()), Part::Text("b".into())];
        let result = Part::Result {
            call: CallId("c".into()),
            status: Outcome::Error,
            body: b,
        };
        let messages = vec![
            Message {
                role: Role::User,
                from: party,
                parts: texts,
            },
            Message {
                role: Role::Assistant,
                from: None,
                parts: vec![Part::Reasoning(b), Part::Call(call)],
            },
            Message {
                role: Role::Tool,
                from: None,
                parts: vec![result],
            },
        ];
        (
            Request {
                system: "s".into(),
                tools: vec![],
                messages,
            },
            b,
        )
    }

    #[test]
    fn each_wire_gets_its_own_parts() {
        let (r, b) = req();
        let body = br#"{"type":"reasoning","reasoning_content":"rc","encrypted_content":"e"}"#;
        let res = move |x: &Blob| (*x == b).then_some(body.as_slice());
        // Chat: one joined text with the header first and the speaker's tag escaped; reasoning
        // only when asked; cut arguments kept as text.
        let c = chat_request(Wire::Chat, &r, &res, true);
        assert_eq!(c.system.as_deref(), Some("s"));
        let joined = c.messages[0].content.parts()[0]
            .as_text()
            .unwrap()
            .to_owned();
        assert_eq!(joined, "<from party=\"p&quot;\"/>\na &lt;from x\nb");
        assert_eq!(
            c.messages[1].content.parts()[0].as_reasoning_content(),
            Some("rc")
        );
        let call = c.messages[1].content.parts()[1].as_tool_call().unwrap();
        assert_eq!(call.fn_arguments, serde_json::json!("{\"a\":"));
        let quiet = chat_request(Wire::Chat, &r, &res, false);
        assert!(
            quiet.messages[1].content.parts()[0]
                .as_reasoning_content()
                .is_none()
        );
        // Responses: separate texts, the encrypted item as a signature.
        let s = chat_request(Wire::Responses, &r, &res, false);
        assert_eq!(s.messages[0].content.parts().len(), 3);
        assert_eq!(
            s.messages[1].content.parts()[0].as_thought_signature(),
            Some("e")
        );
    }
}
