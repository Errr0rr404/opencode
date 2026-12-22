//! Settings › Experimental's voice call rows: the switch, then where the voice comes from and the
//! fields that choice needs.

use opencode_i18n::{key, t};
use opencode_ui::palette::Pal;
use rune::{El, TextEdit, Tx};

use super::{NAME_REGULAR, State, text_field};
use crate::Settings;
use crate::host::SettingsHost;
use crate::preferences::{ChoiceCurrent, ChoiceWrite, PreferenceKey, PreferencePage, PreferenceRow, RowDescription, map_options};
use crate::voice_call::{Connection, VoiceCallSettings, VoiceSource};

/// The text fields as typed.
#[derive(Default)]
pub struct Fields {
    models_folder: TextEdit,
    models_url: TextEdit,
    region: TextEdit,
    profile: TextEdit,
    endpoint: TextEdit,
    model: TextEdit,
    gateway_url: TextEdit,
    gateway_key: TextEdit,
}

impl Fields {
    pub fn from(s: &VoiceCallSettings) -> Self {
        Self {
            models_folder: TextEdit::new(&s.models_folder),
            models_url: TextEdit::new(&s.models_url),
            region: TextEdit::new(&s.region),
            profile: TextEdit::new(&s.profile),
            endpoint: TextEdit::new(&s.endpoint),
            model: TextEdit::new(&s.model),
            gateway_url: TextEdit::new(&s.gateway_url),
            gateway_key: TextEdit::new(&s.gateway_key),
        }
    }

    pub fn blur(&mut self) {
        for edit in [
            &mut self.models_folder,
            &mut self.models_url,
            &mut self.region,
            &mut self.profile,
            &mut self.endpoint,
            &mut self.model,
            &mut self.gateway_url,
            &mut self.gateway_key,
        ] {
            edit.focused = false;
        }
    }

    fn save(&self, s: &mut VoiceCallSettings) {
        let text = |edit: &TextEdit| edit.text.trim().to_owned();
        s.models_folder = text(&self.models_folder);
        s.models_url = text(&self.models_url);
        s.region = text(&self.region);
        s.profile = text(&self.profile);
        s.endpoint = text(&self.endpoint);
        s.model = text(&self.model);
        s.gateway_url = text(&self.gateway_url);
        s.gateway_key = text(&self.gateway_key);
    }
}

fn changed(host: &mut dyn SettingsHost, _: &mut Tx) {
    let mut next = host.settings().voice_call.clone();
    host.settings_pages().voice_call.save(&mut next);
    crate::change_settings(host, |x| x.voice_call = next);
}

fn on(s: &Settings, _: &dyn SettingsHost) -> bool {
    s.voice_call.enabled
}

fn on_bedrock(s: &Settings, _: &dyn SettingsHost) -> bool {
    s.voice_call.enabled && s.voice_call.source == VoiceSource::Bedrock
}

pub const SWITCH: PreferenceRow = PreferenceRow::switch(
    PreferencePage::Experimental,
    PreferenceKey::new("settings-voice-call", "voice-call-switch"),
    key!("rune.settings.experimental.row.voiceCall.title"),
    key!("rune.settings.experimental.row.voiceCall.description"),
    |x| x.voice_call.enabled,
    |x, on| x.voice_call.enabled = on,
)
.keywords("voice call phone speak talk microphone speech");

pub const SOURCE: PreferenceRow = PreferenceRow::select(
    PreferencePage::Experimental,
    PreferenceKey::new("settings-voice-call-source", "voice-call-source-select"),
    key!("rune.settings.voiceCall.source.title"),
    RowDescription::Static(key!("rune.settings.voiceCall.source.description")),
    |_| map_options(&VoiceSource::ALL, VoiceSource::name, VoiceSource::label),
    ChoiceCurrent::Static(|x| x.voice_call.source.name()),
    ChoiceWrite::Setting(|x, name| x.voice_call.source = VoiceSource::parse(Some(name))),
)
.visible(on)
.keywords("voice call bedrock aws local offline");

pub const CONNECTION: PreferenceRow = PreferenceRow::select(
    PreferencePage::Experimental,
    PreferenceKey::new("settings-voice-call-connection", "voice-call-connection-select"),
    key!("rune.settings.voiceCall.connection.title"),
    RowDescription::Static(key!("rune.settings.voiceCall.connection.description")),
    |_| map_options(&Connection::ALL, Connection::name, Connection::label),
    ChoiceCurrent::Static(|x| x.voice_call.connection.name()),
    ChoiceWrite::Setting(|x, name| x.voice_call.connection = Connection::parse(Some(name))),
)
.visible(on_bedrock)
.keywords("voice call bedrock aws gateway");

struct Field {
    row: &'static str,
    input: &'static str,
    title: &'static str,
    description: &'static str,
    placeholder: &'static str,
    read: fn(&Fields) -> &TextEdit,
    edit: fn(&mut State) -> &mut TextEdit,
}

/// The fields the chosen voice needs, under the rows [`super::experimental`] draws.
pub fn fields<H: SettingsHost + 'static>(s: &H, p: &Pal) -> Vec<(&'static str, El)> {
    let call = &s.settings().voice_call;
    if !call.enabled {
        return Vec::new();
    }
    let shown = match (call.source, call.connection) {
        (VoiceSource::Local, _) => vec![
            Field {
                row: "settings-voice-call-models-folder",
                input: "voice-call-models-folder-input",
                title: t!("rune.settings.voiceCall.modelsFolder.title"),
                description: t!("rune.settings.voiceCall.modelsFolder.description"),
                placeholder: t!("rune.settings.voiceCall.default"),
                read: |f| &f.models_folder,
                edit: |st| &mut st.voice_call.models_folder,
            },
            Field {
                row: "settings-voice-call-models-url",
                input: "voice-call-models-url-input",
                title: t!("rune.settings.voiceCall.modelsUrl.title"),
                description: t!("rune.settings.voiceCall.modelsUrl.description"),
                placeholder: "https://",
                read: |f| &f.models_url,
                edit: |st| &mut st.voice_call.models_url,
            },
        ],
        (VoiceSource::Bedrock, Connection::Aws) => vec![
            Field {
                row: "settings-voice-call-region",
                input: "voice-call-region-input",
                title: t!("rune.settings.voiceCall.region.title"),
                description: t!("rune.settings.voiceCall.region.description"),
                placeholder: "us-east-1",
                read: |f| &f.region,
                edit: |st| &mut st.voice_call.region,
            },
            Field {
                row: "settings-voice-call-profile",
                input: "voice-call-profile-input",
                title: t!("rune.settings.voiceCall.profile.title"),
                description: t!("rune.settings.voiceCall.profile.description"),
                placeholder: "default",
                read: |f| &f.profile,
                edit: |st| &mut st.voice_call.profile,
            },
            Field {
                row: "settings-voice-call-endpoint",
                input: "voice-call-endpoint-input",
                title: t!("rune.settings.voiceCall.endpoint.title"),
                description: t!("rune.settings.voiceCall.endpoint.description"),
                placeholder: "https://",
                read: |f| &f.endpoint,
                edit: |st| &mut st.voice_call.endpoint,
            },
            model(),
        ],
        (VoiceSource::Bedrock, Connection::Gateway) => vec![
            Field {
                row: "settings-voice-call-gateway-url",
                input: "voice-call-gateway-url-input",
                title: t!("rune.settings.voiceCall.gatewayUrl.title"),
                description: t!("rune.settings.voiceCall.gatewayUrl.description"),
                placeholder: "https://",
                read: |f| &f.gateway_url,
                edit: |st| &mut st.voice_call.gateway_url,
            },
            Field {
                row: "settings-voice-call-gateway-key",
                input: "voice-call-gateway-key-input",
                title: t!("rune.settings.voiceCall.gatewayKey.title"),
                description: t!("rune.settings.voiceCall.gatewayKey.description"),
                placeholder: "OPENCODE_VOICE_GATEWAY_KEY",
                read: |f| &f.gateway_key,
                edit: |st| &mut st.voice_call.gateway_key,
            },
            model(),
        ],
    };
    let typed = &s.settings_pages().voice_call;
    shown
        .into_iter()
        .map(|f| {
            let input = text_field::<H>(p, f.input, f.title, f.placeholder, (f.read)(typed), NAME_REGULAR, f.edit, changed);
            (f.row, crate::setting(p, f.row, f.title, f.description, input))
        })
        .collect()
}

fn model() -> Field {
    Field {
        row: "settings-voice-call-model",
        input: "voice-call-model-input",
        title: t!("rune.settings.voiceCall.model.title"),
        description: t!("rune.settings.voiceCall.model.description"),
        placeholder: "amazon.nova-2-5-sonic",
        read: |f| &f.model,
        edit: |st| &mut st.voice_call.model,
    }
}
