//! JSON lines between the app and this process: commands on stdin, events on stdout.

use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum In {
    Start(Start),
    /// Fetch the local voice models. Sent only after the user agreed to the download.
    Download { local: Local },
    Mute { on: bool },
    /// Says the last answer again.
    Repeat,
    /// Stops the voice, not the work.
    Quiet,
    Hangup,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
pub struct Start {
    pub server: Server,
    pub session: String,
    #[serde(default)]
    pub settings: Settings,
}

#[derive(Clone, Deserialize, Serialize, PartialEq)]
pub struct Server {
    pub base: String,
    /// The whole Authorization header. It arrives on stdin so that it never shows in a process list.
    #[serde(default)]
    pub auth: Option<String>,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server").field("base", &self.base).field("auth", &self.auth.as_ref().map(|_| "…")).finish()
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    #[default]
    Local,
    Bedrock,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub provider: ProviderKind,
    pub local: Local,
    pub bedrock: Bedrock,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Local {
    /// Where the models are kept; empty means the user's data folder.
    pub models_dir: String,
    /// Where a copy of the model folder is served, for networks that cannot reach the public source.
    pub models_url: String,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    /// Bedrock's own streaming call, signed with the user's AWS credentials.
    #[default]
    Aws,
    /// An OpenAI-style realtime WebSocket in front of Bedrock, as LiteLLM serves it.
    Gateway,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Bedrock {
    pub transport: Transport,
    pub region: String,
    /// A profile from the user's AWS config; empty uses the normal credential chain.
    pub profile: String,
    /// Replaces the Bedrock runtime endpoint, for a gateway or VPC endpoint that passes the call through.
    pub endpoint: String,
    pub model: String,
    pub voice: String,
    pub gateway_url: String,
    /// The name of the environment variable that holds the gateway key. The key itself is never a setting.
    pub gateway_key_env: String,
    /// Or a file that holds it.
    pub gateway_key_file: String,
}

impl Default for Bedrock {
    fn default() -> Self {
        Self {
            transport: Transport::Aws,
            region: "us-east-1".into(),
            profile: String::new(),
            endpoint: String::new(),
            model: "amazon.nova-2-5-sonic".into(),
            voice: "matthew".into(),
            gateway_url: String::new(),
            gateway_key_env: "OPENCODE_VOICE_GATEWAY_KEY".into(),
            gateway_key_file: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Connecting,
    Listening,
    Thinking,
    Speaking,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Who {
    User,
    Agent,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Out {
    Hello { version: u32 },
    State { phase: Phase, muted: bool },
    /// `id` stays the same while a caption grows.
    Caption { id: u64, who: Who, text: String, done: bool },
    /// Microphone level, 0 to 1.
    Level { value: f32 },
    /// The session waits for the user's choice on the screen.
    NeedsDecision { waiting: bool },
    Notice { text: String },
    NeedsModels { bytes: u64 },
    Download { done: u64, total: u64 },
    Downloaded,
    Error { message: String },
    Ended { reason: String },
}
