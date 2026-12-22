//! The events of Nova Sonic, as `InvokeModelWithBidirectionalStream` carries them.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::{Dialect, Heard, TOOLS, argument, decode, marks_interruption, schema};

const PROMPT: &str = "call";
const MICROPHONE: &str = "microphone";

#[derive(Clone, Copy, PartialEq)]
enum Block {
    User,
    /// Text that goes with the sound that follows it.
    Spoken,
    /// The same text again, once it has been said.
    Transcript,
    Other,
}

pub struct Nova {
    voice: String,
    names: u32,
    blocks: HashMap<String, Block>,
    user: String,
}

impl Nova {
    pub fn new(voice: &str) -> Self {
        Self { voice: voice.into(), names: 0, blocks: HashMap::new(), user: String::new() }
    }

    fn block(&mut self, start: Value, content: Option<(&str, &str)>) -> Vec<Value> {
        self.names += 1;
        let name = format!("block-{}", self.names);
        let mut start = start;
        start["promptName"] = PROMPT.into();
        start["contentName"] = name.as_str().into();
        let mut events = vec![event("contentStart", start)];
        if let Some((kind, text)) = content {
            events.push(event(kind, json!({ "promptName": PROMPT, "contentName": name, "content": text })));
        }
        events.push(event("contentEnd", json!({ "promptName": PROMPT, "contentName": name })));
        events
    }
}

fn event(name: &str, body: Value) -> Value {
    json!({ "event": { name: body } })
}

impl Dialect for Nova {
    fn ready_when_open(&self) -> bool {
        true
    }

    fn opening(&mut self, instructions: &str) -> Vec<Value> {
        let tools: Vec<Value> = TOOLS
            .iter()
            .map(|(name, description, argument)| json!({ "toolSpec": { "name": name, "description": description, "inputSchema": { "json": schema(*argument).to_string() } } }))
            .collect();
        let mut events = vec![
            event(
                "sessionStart",
                json!({
                    "inferenceConfiguration": { "maxTokens": 1024, "topP": 0.9, "temperature": 0.7 },
                    "turnDetectionConfiguration": { "endpointingSensitivity": "HIGH" },
                }),
            ),
            event(
                "promptStart",
                json!({
                    "promptName": PROMPT,
                    "textOutputConfiguration": { "mediaType": "text/plain" },
                    "audioOutputConfiguration": {
                        "mediaType": "audio/lpcm", "sampleRateHertz": 24000, "sampleSizeBits": 16, "channelCount": 1,
                        "voiceId": self.voice, "encoding": "base64", "audioType": "SPEECH",
                    },
                    "toolUseOutputConfiguration": { "mediaType": "application/json" },
                    "toolConfiguration": { "tools": tools, "toolChoice": { "auto": {} } },
                }),
            ),
        ];
        events.extend(self.block(json!({ "type": "TEXT", "interactive": false, "role": "SYSTEM", "textInputConfiguration": { "mediaType": "text/plain" } }), Some(("textInput", instructions))));
        events.push(event(
            "contentStart",
            json!({
                "promptName": PROMPT, "contentName": MICROPHONE, "type": "AUDIO", "interactive": true, "role": "USER",
                "audioInputConfiguration": {
                    "mediaType": "audio/lpcm", "sampleRateHertz": 16000, "sampleSizeBits": 16, "channelCount": 1,
                    "audioType": "SPEECH", "encoding": "base64",
                },
            }),
        ));
        events
    }

    fn audio(&mut self, base64: String) -> Vec<Value> {
        vec![event("audioInput", json!({ "promptName": PROMPT, "contentName": MICROPHONE, "content": base64 }))]
    }

    fn tell(&mut self, text: &str) -> Vec<Value> {
        self.block(json!({ "type": "TEXT", "interactive": true, "role": "USER", "textInputConfiguration": { "mediaType": "text/plain" } }), Some(("textInput", text)))
    }

    fn result(&mut self, id: &str, text: &str) -> Vec<Value> {
        let start = json!({
            "type": "TOOL", "interactive": false, "role": "TOOL",
            "toolResultInputConfiguration": { "toolUseId": id, "type": "TEXT", "textInputConfiguration": { "mediaType": "text/plain" } },
        });
        self.block(start, Some(("toolResult", &json!({ "result": text }).to_string())))
    }

    fn closing(&mut self) -> Vec<Value> {
        vec![event("contentEnd", json!({ "promptName": PROMPT, "contentName": MICROPHONE })), event("promptEnd", json!({ "promptName": PROMPT })), event("sessionEnd", json!({}))]
    }

    fn read(&mut self, value: &Value) -> Vec<Heard> {
        let Some((name, body)) = value["event"].as_object().and_then(|event| event.iter().next()) else { return Vec::new() };
        let id = body["contentId"].as_str().unwrap_or_default();
        let text = body["content"].as_str().unwrap_or_default();
        match name.as_str() {
            "contentStart" => {
                let stage = body["additionalModelFields"].as_str().unwrap_or_default();
                let block = match (body["role"].as_str(), body["type"].as_str()) {
                    (Some("USER"), Some("TEXT")) => Block::User,
                    (Some("ASSISTANT"), Some("TEXT")) if stage.contains("FINAL") => Block::Transcript,
                    (Some("ASSISTANT"), Some("TEXT")) => Block::Spoken,
                    _ => Block::Other,
                };
                self.blocks.insert(id.into(), block);
            }
            "textOutput" if marks_interruption(text) => return vec![Heard::Interrupted],
            "textOutput" => match self.blocks.get(id) {
                Some(Block::User) => {
                    self.user = format!("{} {}", self.user, text).trim().into();
                    return vec![Heard::User { text: self.user.clone(), done: false }];
                }
                Some(Block::Spoken) => return vec![Heard::Agent(format!(" {}", text.trim()))],
                _ => {}
            },
            "audioOutput" => return vec![Heard::Audio(decode(text))],
            "toolUse" => {
                return vec![Heard::Tool { id: body["toolUseId"].as_str().unwrap_or_default().into(), name: body["toolName"].as_str().unwrap_or_default().into(), text: argument(text) }];
            }
            "contentEnd" => {
                let block = self.blocks.remove(id);
                if block == Some(Block::User) && !self.user.is_empty() {
                    return vec![Heard::User { text: std::mem::take(&mut self.user), done: true }];
                }
                match body["stopReason"].as_str() {
                    Some("INTERRUPTED") => return vec![Heard::Interrupted],
                    Some("END_TURN") if block != Some(Block::User) => return vec![Heard::TurnEnd],
                    _ => {}
                }
            }
            "completionEnd" => return vec![Heard::TurnEnd],
            _ => {}
        }
        Vec::new()
    }
}
