//! Desktop host adapter for `opencode-feature-voice-call` (`features/voice-call`).
//!
//! A call runs in a program beside the app (`packages/voice`), which a browser can't start; on
//! `wasm32` the feature crate is omitted and the host hooks are no-ops.

#[cfg(not(target_arch = "wasm32"))]
pub use opencode_feature_voice_call::*;

#[cfg(not(target_arch = "wasm32"))]
use opencode_feature_voice_call::protocol::{Bedrock, Local, Provider, Server, Settings, Transport};
#[cfg(not(target_arch = "wasm32"))]
use opencode_kernel::{Feature, KernelBuilder, OverlayRegistration, Slot};
#[cfg(not(target_arch = "wasm32"))]
use rune::{Tx, Waker};

use crate::App;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) static VOICE_CALL: Slot<VoiceCall> = Slot::new();

/// Whether a call is on, from the press on the button to the hang-up (always `false` on `wasm32`).
pub(crate) fn is_active(s: &App) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.kernel.slots.get(&VOICE_CALL).active()
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = s;
        false
    }
}

/// Untracked check for whether the voice program said something the window hasn't taken yet.
pub(crate) fn needs_poll(s: &App) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        s.kernel.slots.try_untracked(&VOICE_CALL).is_some_and(VoiceCall::needs_poll)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = s;
        false
    }
}

/// What the toolbar shows of the call: 0 for no button, else one more than the button's look.
/// Captions and levels leave it alone, so a call doesn't redraw the composer.
pub(crate) fn toolbar_stamp(s: &App) -> u8 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let call = s.kernel.slots.get(&VOICE_CALL);
        let shown = call.active()
            || (s.settings.voice_call.enabled && s.live() && (s.active_session_id().is_some() || can_open(s)));
        if shown { 1 + call.button_stamp() } else { 0 }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = s;
        0
    }
}

#[cfg(target_arch = "wasm32")]
pub fn toolbar(_: &App, _: &crate::palette::Pal) -> Option<rune::El> {
    None
}

/// Whether the screen shows a new tab that a call can turn into a session. A new tab set to make
/// a worktree first waits for its first message.
#[cfg(not(target_arch = "wasm32"))]
fn can_open(s: &App) -> bool {
    matches!(&*s.route, crate::Route::Draft(_)) && s.live() && !s.draft_creates()
}

/// The server's answer for the session of a call from the new tab `draft`: shows it and calls it,
/// or deletes it when the user hung up or went elsewhere in the meantime.
#[cfg(not(target_arch = "wasm32"))]
fn created(
    s: &mut App,
    attempt: rune::machine::Attempt,
    draft: &str,
    key: &opencode_kit::servers::ServerKey,
    info: opencode_kit::model::SessionInfo,
    tx: &mut Tx,
) {
    let id = info.id.clone();
    let here = crate::servers::runtime::active(s) == key
        && matches!(&*s.route, crate::Route::Draft(shown) if shown == draft);
    if !here || !s.kernel.slots.get(&VOICE_CALL).opening(attempt) {
        crate::servers::runtime::with_server(s, key, |s| {
            s.job_async(move |srv| async move {
                srv.delete_session(&id).await.ok();
                Box::new(|_: &mut App, _: &mut Tx| {}) as crate::jobs::Apply
            });
        });
        return not_opened(s, attempt, None, tx);
    }
    s.promote_created(None, &id, &info.directory, tx);
    if s.session(&id).is_none() {
        let rows = &mut *s.sessions;
        opencode_runtime::recent_page::reserve_sessions_for_push(rows, 1);
        rows.insert(0, info);
    }
    *s.diag.status = s.live_status();
    s.open(&id, tx);
    opened(s, attempt, tx);
}

#[cfg(not(target_arch = "wasm32"))]
fn title<'a>(s: &'a App, id: &str) -> Option<&'a str> {
    s.sessions.iter().find(|session| session.id == id).map(|session| &*session.title)
}

/// Whether an approval or a question stands in the message box's place, a subagent's included.
#[cfg(not(target_arch = "wasm32"))]
fn request_shown(s: &App) -> bool {
    let crate::Route::Session { id, .. } = &*s.route else { return false };
    s.dock_shown()
        && !crate::location_missing::replaces_composer(s)
        && crate::session_state::view(s, id) == crate::session_state::View::Session
}

/// A path as typed in Settings, with a leading `~/` spelled out.
#[cfg(not(target_arch = "wasm32"))]
fn expand_home(path: &str) -> String {
    match (path.strip_prefix("~/"), std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest).to_string_lossy().into_owned(),
        _ => path.to_owned(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl VoiceCallHost for App {
    fn voice_call(&self) -> &VoiceCall {
        self.kernel.slots.get(&VOICE_CALL)
    }

    fn voice_call_mut(&mut self) -> &mut VoiceCall {
        self.kernel.slots.get_mut(&VOICE_CALL)
    }

    fn voice_call_waker(&self) -> Option<Waker> {
        self.launch.inbox_wake.clone()
    }

    fn voice_call_enabled(&self) -> bool {
        self.settings.voice_call.enabled
    }

    fn voice_call_target(&self) -> Option<Target> {
        let crate::Source::Live { server, .. } = &*self.source else { return None };
        let id = self.active_session_id()?;
        let title = title(self, id).unwrap_or_default();
        Some(Target {
            server: Server { base: server.base.clone(), auth: server.auth_header().map(Into::into) },
            session: id.to_owned(),
            title: title.to_owned(),
        })
    }

    fn voice_call_can_open(&self) -> bool {
        can_open(self)
    }

    fn open_voice_call_session(&mut self, attempt: rune::machine::Attempt) {
        let crate::Route::Draft(draft) = &*self.route else { return };
        let draft = draft.clone();
        let key = crate::servers::runtime::active(self).clone();
        let directory = self.draft_dir().to_owned();
        let chosen = opencode_pickers::PickerHost::selection(self);
        let id = opencode_kit::client::session_id();
        self.job_async(move |srv| async move {
            let agent = Some(chosen.agent.as_str()).filter(|agent| !agent.is_empty());
            let model = Some(&chosen.model).filter(|model| !model.id.is_empty());
            let made = srv.create_session_as(&id, &directory, agent, model).await.map_err(|e| e.to_string());
            Box::new(move |s: &mut App, tx: &mut Tx| match made {
                Ok(info) => created(s, attempt, &draft, &key, info, tx),
                Err(problem) => not_opened(s, attempt, Some(&problem), tx),
            }) as crate::jobs::Apply
        });
    }

    fn voice_call_settings(&self) -> Settings {
        use crate::settings::voice_call::{Connection, VoiceSource};

        let chosen = &self.settings.voice_call;
        let key_file = chosen.gateway_key_file();
        Settings {
            provider: match chosen.source {
                VoiceSource::Local => Provider::Local,
                VoiceSource::Bedrock => Provider::Bedrock,
            },
            local: Local {
                models_dir: expand_home(&chosen.models_folder),
                models_url: chosen.models_url.clone(),
            },
            bedrock: Bedrock {
                transport: match chosen.connection {
                    Connection::Aws => Transport::Aws,
                    Connection::Gateway => Transport::Gateway,
                },
                region: chosen.region.clone(),
                profile: chosen.profile.clone(),
                endpoint: chosen.endpoint.clone(),
                model: chosen.model.clone(),
                voice: String::new(),
                gateway_url: chosen.gateway_url.clone(),
                gateway_key_env: if key_file.is_none() { chosen.gateway_key.clone() } else { String::new() },
                gateway_key_file: key_file.map(expand_home).unwrap_or_default(),
            },
        }
    }

    fn voice_call_composer_shown(&self) -> bool {
        !self.window.is_settings()
            && !self.settings_open()
            && !crate::servers::connect_screen::should_show(self)
            && (!self.narrow() || self.narrow_view() == crate::narrow::CONVERSATION)
            && (self.composer_mounted() || request_shown(self))
    }

    fn voice_call_title(&self, session: &str) -> Option<&str> {
        title(self, session)
    }

    fn voice_call_session_shown(&self, session: &str) -> bool {
        self.active_session_id() == Some(session)
    }

    fn show_voice_call_session(&mut self, session: &str, tx: &mut Tx) {
        self.open(session, tx);
    }

    fn before_voice_call(&mut self, _: &mut Tx) {
        crate::dictation::cancel(self);
    }
}

/// Kernel feature registration for voice calls.
#[cfg(not(target_arch = "wasm32"))]
pub struct VoiceCallFeature;

#[cfg(not(target_arch = "wasm32"))]
impl Feature<App> for VoiceCallFeature {
    fn id(&self) -> &'static str {
        "feature.voice_call"
    }

    fn register(&self, builder: &mut KernelBuilder<App>) {
        builder.register_slot(&VOICE_CALL);
        builder.register_overlay(
            OverlayRegistration::<App>::new("overlay.voice_call")
                .with_render(crate::overlays::layer::SURFACE_POPOVER, |s, cx| {
                    let p = &crate::palette::pal(s.dark(cx));
                    crate::voice_call::overlay(s, p)
                })
                .above("overlay.dictation"),
        );
        builder
            .schedule(crate::tick::stage::INGEST_SERVERS, "voice_call.poll", |s, _, _| poll(s))
            .after("dictation.poll");
    }
}

#[cfg(all(not(target_arch = "wasm32"), feature = "stories"))]
mod stories {
    //! The storybook's "Composer › Voice call": a call with the voice program's part played.

    use super::protocol::{Out, Phase, Who};
    use super::{VOICE_CALL, VoiceCall};
    use crate::App;
    use crate::stories::{Story, Trigger, replay};

    fn say(s: &mut App, tx: &mut rune::Tx, lines: impl IntoIterator<Item = Out>) {
        tx.animated();
        for line in lines {
            s.kernel.slots.get_mut(&VOICE_CALL).replay(line);
        }
    }

    fn caption(id: u64, who: Who, text: &str) -> Out {
        Out::Caption { id, who, text: text.into() }
    }

    const STORY_KEYS: &[Trigger] = &[
        replay(story_open),
        Trigger {
            key: 'd',
            label: "Needs a decision",
            run: |s, tx| say(s, tx, [Out::NeedsDecision { waiting: true }]),
        },
        Trigger {
            key: 'm',
            label: "Voice models missing",
            run: |s, tx| {
                *s.kernel.slots.get_mut(&VOICE_CALL) = VoiceCall::staged("Retry budget");
                say(s, tx, [Out::NeedsModels { bytes: 870_000_000 }]);
            },
        },
        Trigger {
            key: 'e',
            label: "Failed",
            run: |s, tx| {
                *s.kernel.slots.get_mut(&VOICE_CALL) = VoiceCall::staged("Retry budget");
                say(s, tx, [Out::Error { message: "No microphone was found.".into() }]);
            },
        },
    ];

    fn story_open(s: &mut App, tx: &mut rune::Play<App>) {
        *s.kernel.slots.get_mut(&VOICE_CALL) = VoiceCall::staged("Retry budget");
        tx.after(0.8, |s, tx| {
            say(
                s,
                tx,
                [
                    Out::State { phase: Phase::Listening, muted: false },
                    caption(1, Who::User, "Run the tests and tell me what fails."),
                    Out::Level { value: 0.5 },
                ],
            );
        });
        tx.after(2.0, |s, tx| {
            say(
                s,
                tx,
                [
                    Out::Level { value: 0.0 },
                    Out::State { phase: Phase::Speaking, muted: false },
                    caption(2, Who::Agent, "On it. I'm running the tests now, ask me how it's going at any time."),
                ],
            );
        });
    }

    rune_register::register!(crate::stories::STORY_LIST: Story = [
        Story::composer("Composer/Voice call", STORY_KEYS),
    ]);
}
