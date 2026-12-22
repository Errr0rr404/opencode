//! Voice calls: whether the call button shows, and where the voice comes from. The session's own
//! model isn't chosen here; a call works with whichever one the session uses.

use serde_json::{Value, json};

use crate::prefs::named_enum;

named_enum! {
    /// What listens and speaks.
    VoiceSource {
        Local => "local", "rune.settings.voiceCall.source.local",
        Bedrock => "bedrock", "rune.settings.voiceCall.source.bedrock",
    } default Local
}

named_enum! {
    /// How a Bedrock voice is reached.
    Connection {
        Aws => "aws", "rune.settings.voiceCall.connection.aws",
        Gateway => "gateway", "rune.settings.voiceCall.connection.gateway",
    } default Aws
}

/// Whether calls are on before anyone chose: only in an app that ships the voice program with it
/// (`OPENCODE_RUNE_VOICE=1` in `apps/desktop/scripts/build-app.sh`).
fn on_by_default() -> bool {
    option_env!("OPENCODE_RUNE_VOICE") == Some("1")
}

/// An empty text means the voice program's own default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceCallSettings {
    pub enabled: bool,
    pub source: VoiceSource,
    pub connection: Connection,
    pub models_folder: String,
    pub models_url: String,
    pub region: String,
    pub profile: String,
    pub endpoint: String,
    pub model: String,
    pub gateway_url: String,
    /// Where the gateway's key is found: a file, or the name of an environment variable. Never the
    /// key itself.
    pub gateway_key: String,
}

impl Default for VoiceCallSettings {
    fn default() -> Self {
        Self::from_json(&Value::Null)
    }
}

impl VoiceCallSettings {
    /// The key's file, when [`Self::gateway_key`] names one and not a variable.
    pub fn gateway_key_file(&self) -> Option<&str> {
        self.gateway_key.contains(['/', '\\']).then_some(self.gateway_key.as_str())
    }

    pub fn to_json(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "source": self.source.name(),
            "connection": self.connection.name(),
            "modelsFolder": self.models_folder,
            "modelsUrl": self.models_url,
            "region": self.region,
            "profile": self.profile,
            "endpoint": self.endpoint,
            "model": self.model,
            "gatewayUrl": self.gateway_url,
            "gatewayKey": self.gateway_key,
        })
    }

    pub fn from_json(v: &Value) -> Self {
        let text = |key: &str| v[key].as_str().unwrap_or_default().to_owned();
        Self {
            enabled: v["enabled"].as_bool().unwrap_or_else(on_by_default),
            source: VoiceSource::parse(v["source"].as_str()),
            connection: Connection::parse(v["connection"].as_str()),
            models_folder: text("modelsFolder"),
            models_url: text("modelsUrl"),
            region: text("region"),
            profile: text("profile"),
            endpoint: text("endpoint"),
            model: text("model"),
            gateway_url: text("gatewayUrl"),
            gateway_key: text("gatewayKey"),
        }
    }
}
