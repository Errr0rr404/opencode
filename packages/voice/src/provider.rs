//! What turns speech into text and text into speech. This is the replaceable part: a provider hears
//! 16 kHz frames, says things, and reports what happened. It never sees the session.

pub mod bedrock;
pub mod local;

use crate::call::Voice;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Models are loaded or the connection stands: the call can begin.
    Ready,
    SpeechStarted,
    Partial(String),
    /// Every `SpeechStarted` is followed by `Final` or `NoSpeech`.
    Final(String),
    NoSpeech,
    /// Speech for the player at 24 kHz. Ids only grow.
    Audio { id: u64, samples: Vec<f32> },
    AudioEnd { id: u64 },
    /// The user talked over a provider that speaks for itself: what is still queued must not play.
    Interrupted,
    Said { text: String, done: bool },
    ToolCall { id: String, name: String, text: String },
    Failed(String),
}

pub trait Provider: Send {
    fn voice(&self) -> Voice;
    /// A frame from the microphone. Called without a break; silence when muted.
    fn hear(&mut self, frame: &[f32]);
    /// Reads a line aloud (`Voice::Reads`).
    fn speak(&mut self, id: u64, text: &str);
    fn stop_speaking(&mut self);
    /// Tells the news (`Voice::Converses`).
    fn notify(&mut self, text: &str);
    fn tool_result(&mut self, id: &str, text: &str);
}

/// Where a provider reports to. Must not block.
pub type Report = std::sync::Arc<dyn Fn(Event) + Send + Sync>;
