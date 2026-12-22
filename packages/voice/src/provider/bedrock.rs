//! Voice through a speech-to-speech model on Amazon Bedrock (Nova Sonic).
//!
//! The model hears and speaks by itself, but it only runs the phone call: requests go to the coding
//! session through a tool, and what the session does comes back as text for it to tell.
//!
//! Two ways lead there. `direct` is Bedrock's own streaming call, signed with the user's AWS
//! credentials. `realtime` is a gateway that serves the model as an OpenAI-style WebSocket. Both
//! carry JSON events, so everything above the connection is shared here.

mod direct;
mod nova;
mod realtime;
#[cfg(test)]
mod tests;

use std::collections::{HashSet, VecDeque};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::{Event, Provider, Report};
use crate::audio::level;
use crate::call::Voice;
use crate::protocol::{Bedrock, Transport};

/// 32 ms at 16 kHz, the size Amazon recommends.
const CHUNK: usize = 512;
const OPEN_TIMEOUT: Duration = Duration::from_secs(20);
/// A connection that lived this long and then broke is worth opening again.
const STEADY: Duration = Duration::from_secs(10);
const FAREWELL: Duration = Duration::from_millis(800);
/// What a new connection is told about the call so far.
const HISTORY_BYTES: usize = 12_000;
const QUIET: f32 = 0.05;
/// About a second without speech.
const QUIET_CHUNKS: u32 = 30;

const INSTRUCTIONS: &str = "You are the voice on a phone call between a person and their coding session. \
The session is a separate agent on the person's computer: it reads, writes and runs the code. You cannot see the code and you never do that work yourself. \
Speak like a colleague on the phone: one or two short sentences, plain words, no lists, no code, no symbols read aloud. \
When the person asks for anything about the code, the project or a task, call send_to_session with their request in full, in their own words, then say in a few words that you passed it on. Never answer such a question yourself and never guess a result. \
When they ask how it is going or what is happening, call session_status and tell them the answer. \
When they want the work stopped, call stop_session. \
Small talk and questions about this call you answer yourself. \
Some messages are not from the person. A line that starts with [session] is what the session has just written: tell the person the point of it in your own short words, and leave code, paths and logs to the screen. A line that starts with [call] is what you should tell the person now. Never read the brackets aloud. \
If the session asks for an approval, say what it asks for and that the buttons are on the screen. You cannot approve or refuse anything, and nobody can do so by voice.";

pub fn start(settings: &Bedrock, report: Report) -> Result<Box<dyn Provider>, String> {
    let way = match settings.transport {
        Transport::Aws => {
            let voice = settings.voice.clone();
            let settings = settings.clone();
            Way { dial: Box::new(move || direct::dial(settings.model.clone(), direct::client(settings.clone()))), dialect: Box::new(move || Box::new(nova::Nova::new(&voice))) }
        }
        Transport::Gateway => {
            let target = realtime::Target::new(settings)?;
            let voice = settings.voice.clone();
            Way { dial: Box::new(move || realtime::dial(target.clone())), dialect: Box::new(move || Box::new(realtime::Realtime::new(&voice))) }
        }
    };
    Ok(Box::new(Conversation::start(way, Limits::default(), report)?))
}

/// The functions the model may call, as name, description and the description of the one argument.
const TOOLS: [(&str, &str, Option<&str>); 3] = [
    ("send_to_session", "Passes a request or an answer from the person on to the coding session.", Some("What the person wants, complete and in their own words.")),
    ("session_status", "Tells what the coding session is doing right now.", None),
    ("stop_session", "Stops what the coding session is doing.", None),
];

fn schema(argument: Option<&str>) -> Value {
    match argument {
        Some(text) => json!({ "type": "object", "properties": { "request": { "type": "string", "description": text } }, "required": ["request"] }),
        None => json!({ "type": "object", "properties": {} }),
    }
}

/// The one argument, whatever the model called it.
fn argument(raw: &str) -> String {
    let value: Value = serde_json::from_str(raw).unwrap_or_default();
    let text = value["request"].as_str().or_else(|| value.as_object()?.values().find_map(Value::as_str));
    text.unwrap_or_default().to_owned()
}

/// What a connection means, freed from its event names.
#[derive(Debug, Clone, PartialEq)]
enum Heard {
    Ready,
    User { text: String, done: bool },
    /// Appended as it is to what was said before in this turn.
    Agent(String),
    Audio(Vec<f32>),
    Interrupted,
    TurnEnd,
    Tool { id: String, name: String, text: String },
    Failed(String),
}

trait Dialect: Send {
    /// Whether an open connection is all it takes to begin.
    fn ready_when_open(&self) -> bool;
    fn opening(&mut self, instructions: &str) -> Vec<Value>;
    fn audio(&mut self, base64: String) -> Vec<Value>;
    fn tell(&mut self, text: &str) -> Vec<Value>;
    fn result(&mut self, id: &str, text: &str) -> Vec<Value>;
    fn closing(&mut self) -> Vec<Value>;
    fn read(&mut self, event: &Value) -> Vec<Heard>;
}

enum Arrived {
    Open,
    Event(Value),
    /// The connection is gone; empty when the other side closed it in an orderly way.
    Closed(String),
}

/// A connection. Its task ends when `send` is dropped or the other side closes.
struct Link {
    send: UnboundedSender<Value>,
    receive: UnboundedReceiver<Arrived>,
}

struct Way {
    dial: Box<dyn Fn() -> Link + Send>,
    dialect: Box<dyn Fn() -> Box<dyn Dialect> + Send>,
}

/// Bedrock ends a connection after eight minutes, so a longer call moves to a new one: in a quiet
/// moment after `calm`, at `latest` in any case.
struct Limits {
    calm: Duration,
    latest: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self { calm: Duration::from_secs(420), latest: Duration::from_secs(465) }
    }
}

enum Ask {
    Hear(Vec<f32>),
    Tell(String),
    Result { id: String, text: String },
}

struct Conversation {
    asks: Option<UnboundedSender<Ask>>,
    gone: mpsc::Receiver<()>,
    chunk: Vec<f32>,
}

impl Conversation {
    fn start(way: Way, limits: Limits, report: Report) -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|error| format!("Could not start the voice connection: {error}"))?;
        let (asks, rx) = unbounded_channel();
        let (done, gone) = mpsc::channel();
        std::thread::spawn(move || {
            runtime.block_on(converse(way, limits, rx, report));
            let _ = done.send(());
        });
        Ok(Self { asks: Some(asks), gone, chunk: Vec::with_capacity(CHUNK) })
    }

    fn ask(&self, ask: Ask) {
        if let Some(asks) = &self.asks {
            let _ = asks.send(ask);
        }
    }
}

impl Provider for Conversation {
    fn voice(&self) -> Voice {
        Voice::Converses
    }

    fn hear(&mut self, frame: &[f32]) {
        self.chunk.extend_from_slice(frame);
        if self.chunk.len() >= CHUNK {
            let rest = self.chunk.split_off(CHUNK);
            let chunk = std::mem::replace(&mut self.chunk, rest);
            self.ask(Ask::Hear(chunk));
        }
    }

    fn speak(&mut self, _: u64, text: &str) {
        self.notify(text);
    }

    /// The engine drops the sound of this turn by its id; the model cannot be told to stop.
    fn stop_speaking(&mut self) {}

    fn notify(&mut self, text: &str) {
        self.ask(Ask::Tell(text.into()));
    }

    fn tool_result(&mut self, id: &str, text: &str) {
        self.ask(Ask::Result { id: id.into(), text: text.into() });
    }
}

impl Drop for Conversation {
    fn drop(&mut self) {
        self.asks = None;
        // Leaves the connection the time to say goodbye, so that it does not count as open any longer.
        let _ = self.gone.recv_timeout(FAREWELL);
    }
}

enum Over {
    HungUp,
    Renew,
    Lost { message: String, lasted: Duration },
}

/// What outlives a connection.
struct Talk {
    report: Report,
    /// The last id used for sound, and whether it is still open.
    id: u64,
    open: bool,
    said: String,
    history: VecDeque<String>,
    ready: bool,
}

async fn converse(way: Way, limits: Limits, mut asks: UnboundedReceiver<Ask>, report: Report) {
    let mut talk = Talk { report, id: 0, open: false, said: String::new(), history: VecDeque::new(), ready: false };
    loop {
        match session(&way, &limits, &mut asks, &mut talk).await {
            Over::HungUp => return,
            Over::Renew => talk.turn_end(),
            Over::Lost { lasted, .. } if lasted > STEADY => talk.turn_end(),
            Over::Lost { message, .. } => {
                (talk.report)(Event::Failed(plain(&message)));
                return;
            }
        }
    }
}

async fn session(way: &Way, limits: &Limits, asks: &mut UnboundedReceiver<Ask>, talk: &mut Talk) -> Over {
    let mut dialect = (way.dialect)();
    let mut link = (way.dial)();
    let send = |events: Vec<Value>, link: &Link| events.into_iter().for_each(|event| drop(link.send.send(event)));
    send(dialect.opening(&talk.instructions()), &link);
    let started = Instant::now();
    let mut ready_at: Option<Instant> = None;
    let mut quiet = 0;
    let mut tools: HashSet<String> = HashSet::new();
    let over = loop {
        tokio::select! {
            ask = asks.recv(), if ready_at.is_some() => match ask {
                None => break Over::HungUp,
                Some(Ask::Hear(chunk)) => {
                    quiet = if level(&chunk) < QUIET { quiet + 1 } else { 0 };
                    send(dialect.audio(encode(&chunk)), &link);
                    let calm = quiet >= QUIET_CHUNKS && !talk.open && tools.is_empty();
                    if started.elapsed() > if calm { limits.calm } else { limits.latest } {
                        break Over::Renew;
                    }
                }
                Some(Ask::Tell(text)) => send(dialect.tell(&text), &link),
                Some(Ask::Result { id, text }) => {
                    // A new connection knows nothing of what the one before it asked for.
                    let events = if tools.remove(&id) { dialect.result(&id, &text) } else { dialect.tell(&format!("[call] {text}")) };
                    send(events, &link);
                }
            },
            arrived = link.receive.recv() => {
                let heard = match arrived {
                    Some(Arrived::Open) if dialect.ready_when_open() => vec![Heard::Ready],
                    Some(Arrived::Open) => Vec::new(),
                    Some(Arrived::Event(event)) => dialect.read(&event),
                    Some(Arrived::Closed(message)) => vec![Heard::Failed(message)],
                    None => vec![Heard::Failed(String::new())],
                };
                let mut lost = None;
                for heard in heard {
                    match heard {
                        Heard::Ready => {
                            ready_at.get_or_insert_with(Instant::now);
                        }
                        Heard::Tool { ref id, .. } => {
                            tools.insert(id.clone());
                        }
                        Heard::Failed(message) => {
                            lost = Some(message);
                            break;
                        }
                        _ => {}
                    }
                    talk.heard(heard);
                }
                if let Some(message) = lost {
                    return Over::Lost { message, lasted: ready_at.map_or(Duration::ZERO, |at| at.elapsed()) };
                }
            }
            () = tokio::time::sleep_until((started + OPEN_TIMEOUT).into()), if ready_at.is_none() => {
                return Over::Lost { message: "no answer".into(), lasted: Duration::ZERO };
            }
        }
    };
    send(dialect.closing(), &link);
    let Link { send, mut receive } = link;
    drop(send);
    if matches!(over, Over::HungUp) {
        let _ = tokio::time::timeout(FAREWELL / 2, async { while receive.recv().await.is_some() {} }).await;
    }
    over
}

impl Talk {
    fn heard(&mut self, heard: Heard) {
        match heard {
            Heard::Ready => {
                if !std::mem::replace(&mut self.ready, true) {
                    (self.report)(Event::Ready);
                }
            }
            Heard::User { text, done: false } => (self.report)(Event::Partial(text)),
            Heard::User { text, done: true } => {
                self.turn_end();
                self.keep("Person", &text);
                (self.report)(Event::Final(text));
            }
            Heard::Agent(text) => {
                self.said.push_str(&text);
                (self.report)(Event::Said { text, done: false });
            }
            Heard::Audio(samples) => {
                if !std::mem::replace(&mut self.open, true) {
                    self.id += 1;
                }
                (self.report)(Event::Audio { id: self.id, samples });
            }
            Heard::Interrupted => {
                self.turn_end();
                (self.report)(Event::Interrupted);
            }
            Heard::TurnEnd => self.turn_end(),
            Heard::Tool { id, name, text } => (self.report)(Event::ToolCall { id, name, text }),
            Heard::Failed(_) => {}
        }
    }

    fn turn_end(&mut self) {
        if std::mem::take(&mut self.open) {
            (self.report)(Event::AudioEnd { id: self.id });
        }
        let said = std::mem::take(&mut self.said);
        if !said.is_empty() {
            self.keep("You", &said);
            (self.report)(Event::Said { text: String::new(), done: true });
        }
    }

    fn keep(&mut self, who: &str, text: &str) {
        self.history.push_back(format!("{who}: {}", text.trim()));
        while self.history.len() > 1 && self.history.iter().map(String::len).sum::<usize>() > HISTORY_BYTES {
            self.history.pop_front();
        }
    }

    fn instructions(&self) -> String {
        if self.history.is_empty() {
            return INSTRUCTIONS.into();
        }
        let history = self.history.iter().map(String::as_str).collect::<Vec<_>>().join("\n");
        format!("{INSTRUCTIONS}\n\nThe call is already going on. Don't greet the person again. This was said so far:\n{history}")
    }
}

fn encode(samples: &[f32]) -> String {
    STANDARD.encode(samples.iter().flat_map(|sample| ((sample.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect::<Vec<u8>>())
}

fn decode(text: &str) -> Vec<f32> {
    let bytes = STANDARD.decode(text).unwrap_or_default();
    bytes.as_chunks::<2>().0.iter().map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32768.0).collect()
}

/// Nova marks an interruption with this text where words should be.
fn marks_interruption(text: &str) -> bool {
    text.contains("interrupted") && serde_json::from_str::<Value>(text).is_ok_and(|value| value["interrupted"] == true)
}

/// Says in plain words what usually helps, and keeps the original message.
fn plain(message: &str) -> String {
    let has = |parts: &[&str]| parts.iter().any(|part| message.to_lowercase().contains(part));
    let hint = if has(&["expired", "sso", "token has"]) {
        "The AWS sign-in has expired. Sign in again (for example with `aws sso login`) and call again."
    } else if has(&["credential", "no providers in chain"]) {
        "No AWS credentials were found. Check the AWS profile in the call settings."
    } else if has(&["accessdenied", "not authorized", "403", "forbidden", "401", "unauthorized"]) {
        "Access was refused. The account or the gateway key needs permission to use the voice model."
    } else if has(&["validationexception", "resourcenotfound", "404", "model identifier"]) {
        "The voice model was not found. Check the model and the region in the call settings."
    } else if has(&["throttl", "servicequota", "429"]) {
        "Too many calls are open on this account. Try again in a moment."
    } else {
        "The voice connection to Bedrock failed."
    };
    if message.is_empty() { hint.into() } else { format!("{hint} ({message})") }
}
