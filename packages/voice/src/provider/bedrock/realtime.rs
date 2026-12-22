//! A gateway that serves Nova Sonic as an OpenAI-style realtime WebSocket, as LiteLLM does at
//! `/v1/realtime`. It holds the AWS access; the user only has a key for the gateway.

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::{Error, Message};

use super::{Arrived, Dialect, Heard, Link, TOOLS, argument, decode, marks_interruption, schema};
use crate::protocol::Bedrock;

#[derive(Clone)]
pub struct Target {
    url: String,
    key: String,
}

impl Target {
    pub fn new(settings: &Bedrock) -> Result<Self, String> {
        Ok(Self { url: address(&settings.gateway_url, &settings.model)?, key: key(settings)? })
    }
}

/// Accepts the address people have at hand, usually the one their model provider is set to.
pub fn address(url: &str, model: &str) -> Result<String, String> {
    let url = url.trim();
    let url = match url.split_once("://") {
        Some(("https" | "wss", rest)) => format!("wss://{rest}"),
        Some(("http" | "ws", rest)) => format!("ws://{rest}"),
        _ => return Err("The gateway address in the call settings must start with https://".into()),
    };
    let (path, query) = url.split_once('?').map_or((url.as_str(), ""), |(path, query)| (path, query));
    let path = path.trim_end_matches('/');
    let path = if path.ends_with("/realtime") {
        path.to_owned()
    } else if path.ends_with("/v1") {
        format!("{path}/realtime")
    } else {
        format!("{path}/v1/realtime")
    };
    let query = if query.split('&').any(|part| part.starts_with("model=")) {
        query.to_owned()
    } else {
        let model: String = model.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect();
        [query, &format!("model={model}")].iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join("&")
    };
    Ok(format!("{path}?{query}"))
}

fn key(settings: &Bedrock) -> Result<String, String> {
    let file = settings.gateway_key_file.trim();
    if !file.is_empty() {
        let key = std::fs::read_to_string(file).map_err(|error| format!("Could not read the gateway key file: {error}"))?;
        return Ok(key.trim().into());
    }
    std::env::var(&settings.gateway_key_env).map(|key| key.trim().into()).map_err(|_| format!("The gateway key is missing: set {} or a key file in the call settings", settings.gateway_key_env))
}

pub fn dial(target: Target) -> Link {
    let (send, outgoing) = unbounded_channel();
    let (arrived, receive) = unbounded_channel();
    tokio::spawn(async move {
        let result = carry(target, outgoing, &arrived).await;
        let _ = arrived.send(Arrived::Closed(result.err().map(|error| describe(&error)).unwrap_or_default()));
    });
    Link { send, receive }
}

async fn carry(target: Target, mut outgoing: UnboundedReceiver<Value>, arrived: &UnboundedSender<Arrived>) -> Result<(), Error> {
    let mut request = target.url.as_str().into_client_request()?;
    let mut bearer = HeaderValue::from_str(&format!("Bearer {}", target.key))?;
    bearer.set_sensitive(true);
    request.headers_mut().insert("Authorization", bearer);
    let (socket, _) = tokio_tungstenite::connect_async(request).await?;
    let _ = arrived.send(Arrived::Open);
    let (mut write, mut read) = socket.split();
    let mut writing = true;
    loop {
        tokio::select! {
            event = outgoing.recv(), if writing => match event {
                Some(event) => write.send(Message::text(event.to_string())).await?,
                None => {
                    writing = false;
                    write.send(Message::Close(None)).await?;
                }
            },
            message = read.next() => match message {
                Some(Ok(Message::Text(text))) => {
                    if let Ok(event) = serde_json::from_str(&text) {
                        let _ = arrived.send(Arrived::Event(event));
                    }
                }
                Some(Ok(Message::Close(frame))) => {
                    let reason = frame.map(|frame| frame.reason.to_string()).unwrap_or_default();
                    return if writing && !reason.is_empty() { Err(Error::Io(std::io::Error::other(reason))) } else { Ok(()) };
                }
                Some(Ok(_)) => {}
                Some(Err(error)) => return Err(error),
                None => return Ok(()),
            },
        }
    }
}

fn describe(error: &Error) -> String {
    match error {
        Error::Http(response) => {
            let body = response.body().as_deref().map(String::from_utf8_lossy).unwrap_or_default();
            format!("the gateway answered {} {}", response.status(), body.chars().take(200).collect::<String>()).trim().into()
        }
        error => error.to_string(),
    }
}

pub struct Realtime {
    voice: String,
    user: String,
    started: bool,
    /// The user began to talk: what still arrives of the answer is old.
    cut: bool,
}

impl Realtime {
    pub fn new(voice: &str) -> Self {
        Self { voice: voice.into(), user: String::new(), started: false, cut: false }
    }

    /// The gateway does not say that an answer was interrupted, so new words from the user mean it.
    fn user_words(&mut self) -> Vec<Heard> {
        self.cut = false;
        if self.user.is_empty() { vec![Heard::Interrupted] } else { Vec::new() }
    }
}

impl Dialect for Realtime {
    fn ready_when_open(&self) -> bool {
        false
    }

    fn opening(&mut self, instructions: &str) -> Vec<Value> {
        let tools: Vec<Value> = TOOLS.iter().map(|(name, description, argument)| json!({ "type": "function", "name": name, "description": description, "parameters": schema(*argument) })).collect();
        vec![json!({
            "type": "session.update",
            "session": {
                "modalities": ["audio", "text"],
                "instructions": instructions,
                "voice": self.voice,
                "input_audio_format": "pcm16",
                "output_audio_format": "pcm16",
                "input_sample_rate_hertz": 16000,
                "output_sample_rate_hertz": 24000,
                "tools": tools,
                "tool_choice": "auto",
            },
        })]
    }

    fn audio(&mut self, base64: String) -> Vec<Value> {
        vec![json!({ "type": "input_audio_buffer.append", "audio": base64 })]
    }

    fn tell(&mut self, text: &str) -> Vec<Value> {
        vec![
            json!({ "type": "conversation.item.create", "item": { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": text }] } }),
            json!({ "type": "response.create" }),
        ]
    }

    fn result(&mut self, id: &str, text: &str) -> Vec<Value> {
        vec![
            json!({ "type": "conversation.item.create", "item": { "type": "function_call_output", "call_id": id, "output": json!({ "result": text }).to_string() } }),
            json!({ "type": "response.create" }),
        ]
    }

    fn closing(&mut self) -> Vec<Value> {
        Vec::new()
    }

    fn read(&mut self, event: &Value) -> Vec<Heard> {
        let delta = event["delta"].as_str().unwrap_or_default();
        match event["type"].as_str().unwrap_or_default() {
            "session.updated" => {
                self.started = true;
                vec![Heard::Ready]
            }
            // Later ones concern a single message, and a broken connection closes by itself.
            "error" if !self.started => vec![Heard::Failed(event["error"]["message"].as_str().unwrap_or("the gateway refused the session").into())],
            "input_audio_buffer.speech_started" => {
                self.cut = true;
                vec![Heard::Interrupted]
            }
            "input_audio_buffer.speech_stopped" | "response.created" | "response.done" => {
                self.cut = false;
                if event["type"] == "response.done" { vec![Heard::TurnEnd] } else { Vec::new() }
            }
            "conversation.item.input_audio_transcription.delta" => {
                let mut heard = self.user_words();
                self.user.push_str(delta);
                heard.push(Heard::User { text: self.user.clone(), done: false });
                heard
            }
            "conversation.item.input_audio_transcription.completed" => {
                let mut heard = self.user_words();
                self.user.clear();
                heard.push(Heard::User { text: event["transcript"].as_str().unwrap_or_default().into(), done: true });
                heard
            }
            "response.text.delta" | "response.output_text.delta" if marks_interruption(delta) => vec![Heard::Interrupted],
            _ if self.cut => Vec::new(),
            // One delta is a whole sentence here, without the space between two of them.
            "response.text.delta" | "response.output_text.delta" => vec![Heard::Agent(format!(" {}", delta.trim()))],
            "response.audio_transcript.delta" | "response.output_audio_transcript.delta" => vec![Heard::Agent(delta.into())],
            "response.audio.delta" | "response.output_audio.delta" => vec![Heard::Audio(decode(delta))],
            "response.function_call_arguments.done" => {
                let text = |name: &str| event[name].as_str().unwrap_or_default().to_owned();
                vec![Heard::Tool { id: text("call_id"), name: text("name"), text: argument(&text("arguments")) }]
            }
            _ => Vec::new(),
        }
    }
}
