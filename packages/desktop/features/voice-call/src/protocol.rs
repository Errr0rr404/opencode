//! JSON lines between the app and the voice program. The other side of this contract is
//! `packages/voice/src/protocol.rs`; a change there raises [`VERSION`] in both.

use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum In {
    Start(Start),
    /// Fetches the local voice models. Sent only after the user agreed to the download.
    Download { local: Local },
    Mute { on: bool },
    /// Stops the voice, not the work.
    Quiet,
    Hangup,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Start {
    pub server: Server,
    pub session: String,
    pub settings: Settings,
}

#[derive(Clone, Serialize, PartialEq)]
pub struct Server {
    pub base: String,
    /// The whole Authorization header. It travels on stdin so that it never shows in a process
    /// list.
    pub auth: Option<String>,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server").field("base", &self.base).field("auth", &self.auth.as_ref().map(|_| "…")).finish()
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    #[default]
    Local,
    Bedrock,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Settings {
    pub provider: Provider,
    pub local: Local,
    pub bedrock: Bedrock,
}

/// Empty fields mean the voice program's own defaults.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Local {
    pub models_dir: String,
    pub models_url: String,
}

#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    /// Bedrock's own streaming call, signed with the user's AWS credentials.
    #[default]
    Aws,
    /// A realtime WebSocket in front of Bedrock.
    Gateway,
}

/// An empty field is left out of the message, so that the voice program's default stands.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Bedrock {
    pub transport: Transport,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub region: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub profile: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub endpoint: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub voice: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub gateway_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub gateway_key_env: String,
    /// A file that holds the gateway's key, for apps that don't see the shell's variables.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub gateway_key_file: String,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Connecting,
    Listening,
    Thinking,
    Speaking,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Who {
    User,
    Agent,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Out {
    Hello { version: u32 },
    State { phase: Phase, muted: bool },
    /// `id` stays the same while a caption grows.
    Caption { id: u64, who: Who, text: Box<str> },
    /// Microphone level, 0 to 1.
    Level { value: f32 },
    /// The session waits for the user's choice on the screen.
    NeedsDecision { waiting: bool },
    Notice { text: Box<str> },
    NeedsModels { bytes: u64 },
    Download { done: u64, total: u64 },
    Downloaded,
    Error { message: Box<str> },
    Ended { reason: Box<str> },
}
