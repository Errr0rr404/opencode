//! Voice calls with a session.
//!
//! The call runs in its own program (`packages/voice`), which listens, speaks and talks to the
//! OpenCode server. The session's own model keeps doing the work. This crate starts and stops
//! that program, follows what it says and draws the call: a button in the composer and a card with
//! live captions. A command is never approved here: the card only points at the session that asks.

#![forbid(unsafe_code)]

mod machine;
mod process;
pub mod protocol;
mod view;

use rune::machine::Seq;
use rune::{Tx, WakeKey, Waker};

pub use machine::{Call, Caption, Event, Live, State};
use machine::{Effect, step};
use process::{Inbox, News, Process};
use protocol::{Out, Server, Start};
pub use view::{BUTTON, overlay, toolbar};

/// Whether this computer has the voice program. Without it the app never mentions voice calls.
pub fn available() -> bool {
    process::program().is_some()
}

/// The session a new call is about.
pub struct Target {
    pub server: Server,
    pub session: String,
    pub title: String,
    /// Whether the server has the session already.
    pub ready: bool,
}

/// What the window shows, for a press that has to wait.
pub struct Page {
    /// Names the page. A press counts only for the page it was made on.
    pub key: String,
    /// It still loads what a new session needs. A press waits for it this many seconds at most:
    /// nobody wants a microphone to open long after the press.
    pub loading: Option<f64>,
}

/// A press on the call button of a page that was still loading.
struct Pressed {
    page: String,
    /// On the window's clock.
    at: f64,
}

const PRESSED_WAKE_KEY: WakeKey = WakeKey::new(0x766f_6963_6563_616c);

/// What the call needs from the app.
pub trait VoiceCallHost: opencode_kernel::AppEnv {
    fn voice_call(&self) -> &VoiceCall;
    fn voice_call_mut(&mut self) -> &mut VoiceCall;
    fn voice_call_waker(&self) -> Option<Waker>;
    /// Whether voice calls are switched on in Settings.
    fn voice_call_enabled(&self) -> bool;
    /// Whether a call can start here: a session of a live server is on screen, or a new one that it
    /// can create.
    fn voice_call_possible(&self) -> bool;
    fn voice_call_page(&self) -> Page;
    /// The session on screen. A new-session page starts its session first.
    fn voice_call_target(&mut self, tx: &mut Tx) -> Option<Target>;
    /// Whether the message box, or a request in its place, is on screen for the card to stand on.
    fn voice_call_composer_shown(&self) -> bool;
    /// What `session` is called now.
    fn voice_call_title(&self, session: &str) -> Option<&str>;
    /// Whether the call's session can be brought on screen: it isn't there yet, and it is on the
    /// server that the window shows.
    fn voice_call_can_show(&self, start: &Start) -> bool;
    fn show_voice_call_session(&mut self, session: &str, tx: &mut Tx);
    /// Lets go of the microphone elsewhere in the app before a call takes it.
    fn before_voice_call(&mut self, tx: &mut Tx);
    /// How [`remove_models`] went.
    fn voice_models_removed(&mut self, result: Result<(), Box<str>>);
}

/// The window's one call.
#[derive(Default)]
pub struct VoiceCall {
    state: State,
    attempts: Seq,
    inbox: Inbox,
    process: Option<Process>,
    pressed: Option<Pressed>,
}

impl VoiceCall {
    /// A call without a program, for the storybook. [`VoiceCall::replay`] plays the program's part.
    pub fn staged(title: &str) -> Self {
        let mut call = Self::default();
        let start = Start { server: Server { base: String::new(), auth: None }, session: String::new() };
        let attempt = call.attempts.next();
        call.state = State::Starting(Call { attempt, title: title.into(), start: Box::new(start) });
        call
    }

    pub fn replay(&mut self, out: Out) {
        if let Some(attempt) = self.state.call().map(|call| call.attempt) {
            drop(step(&mut self.state, Event::Said(attempt, out)));
        }
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn active(&self) -> bool {
        self.state.call().is_some()
    }

    /// Changes only when the call button looks different, never with captions or levels.
    pub fn button_stamp(&self) -> u8 {
        if self.pressed() {
            return 1;
        }
        match self.state {
            State::Idle | State::Failed { .. } | State::Removing(_) => 0,
            State::Opening(_) | State::Starting(_) => 1,
            State::Asking { .. } | State::Downloading { .. } | State::Live { .. } => 2,
        }
    }

    /// The session that the call waits for, while the server creates it.
    pub fn opening(&self) -> Option<&str> {
        match &self.state {
            State::Opening(call) => Some(&call.start.session),
            _ => None,
        }
    }

    /// The button was pressed, and the call starts once the page has loaded.
    pub fn pressed(&self) -> bool {
        self.pressed.is_some()
    }

    /// Whether the wait of a press is over, now that the window shows `page`.
    pub fn press_due(&self, page: &Page, now: f64) -> bool {
        self.pressed.as_ref().is_some_and(|pressed| {
            page.key != pressed.page || page.loading.is_none_or(|patience| now >= pressed.at + patience)
        })
    }

    /// The program said something that the window hasn't taken yet.
    pub fn needs_poll(&self) -> bool {
        !self.inbox.is_empty()
    }
}

fn dispatch(host: &mut dyn VoiceCallHost, event: Event) {
    let wake = host.voice_call_waker();
    let call = host.voice_call_mut();
    let mut removal = None;
    for effect in step(&mut call.state, event) {
        match effect {
            Effect::Launch(attempt) => {
                call.process = Some(Process::launch(attempt, call.inbox.clone(), wake.clone()));
            }
            Effect::Send(command) => {
                if let Some(process) = &call.process {
                    process.send(command);
                }
            }
            Effect::Close => call.process = None,
            Effect::Removed(result) => removal = Some(result),
        }
    }
    if let Some(result) = removal {
        host.voice_models_removed(result);
    }
}

/// The call button: calls the session on screen, or hangs up.
pub fn toggle(host: &mut dyn VoiceCallHost, tx: &mut Tx) {
    if host.voice_call().active() {
        return act(host, Event::HangUp, tx);
    }
    if host.voice_call().pressed() {
        host.voice_call_mut().pressed = None;
        return tx.cancel_wake(PRESSED_WAKE_KEY);
    }
    // While the models are being deleted no call can start, so no session may either.
    if host.voice_call().state.attempt().is_some() || !host.voice_call_possible() {
        return;
    }
    if !wait_for_page(host, tx) && !call(host, tx) {
        // The call tries a failed load again, which leaves the page loading.
        wait_for_page(host, tx);
    }
}

fn wait_for_page(host: &mut dyn VoiceCallHost, tx: &mut Tx) -> bool {
    let page = host.voice_call_page();
    let Some(patience) = page.loading else { return false };
    let at = tx.clock();
    host.voice_call_mut().pressed = Some(Pressed { page: page.key, at });
    tx.wake_at_key(PRESSED_WAKE_KEY, at + patience);
    true
}

/// Calls the session on screen. False when there is none; the app has said why.
fn call(host: &mut dyn VoiceCallHost, tx: &mut Tx) -> bool {
    host.before_voice_call(tx);
    let Some(target) = host.voice_call_target(tx) else { return false };
    let attempt = host.voice_call_mut().attempts.next();
    let start = Start { server: target.server, session: target.session };
    let call = Call { attempt, title: target.title.into(), start: Box::new(start) };
    act(host, if target.ready { Event::Dial(call) } else { Event::Wait(call) }, tx);
    true
}

/// Each frame: a press that waited for its page starts the call, or ends with the page.
pub fn poll_press(host: &mut dyn VoiceCallHost, tx: &mut Tx) -> bool {
    let Some(at) = host.voice_call().pressed.as_ref().map(|pressed| pressed.at) else { return false };
    let page = host.voice_call_page();
    if !host.voice_call().press_due(&page, tx.clock()) {
        if let Some(patience) = page.loading {
            tx.wake_at_key(PRESSED_WAKE_KEY, at + patience);
        }
        return false;
    }
    let pressed = host.voice_call_mut().pressed.take();
    tx.cancel_wake(PRESSED_WAKE_KEY);
    if pressed.is_some_and(|pressed| pressed.page == page.key) && host.voice_call_possible() {
        call(host, tx);
    }
    true
}

/// How creating `session` went, for the call that waits for it.
pub fn session_settled(host: &mut dyn VoiceCallHost, session: &str, made: bool) {
    if host.voice_call().opening() != Some(session) {
        return;
    }
    if let Some(attempt) = host.voice_call().state.attempt() {
        dispatch(host, if made { Event::Made(attempt) } else { Event::Lost(attempt) });
    }
}

/// Ends the call of a window that goes out of sight: nobody could see that the microphone is on.
pub fn hang_up(host: &mut dyn VoiceCallHost) {
    if host.voice_call().pressed() {
        host.voice_call_mut().pressed = None;
    }
    dispatch(host, Event::HangUp);
}

/// Deletes the downloaded voice models, unless a call is using them.
pub fn remove_models(host: &mut dyn VoiceCallHost, tx: &mut Tx) {
    let attempt = host.voice_call_mut().attempts.next();
    act(host, Event::Remove(attempt), tx);
}

/// Something the user pressed on the card.
pub(crate) fn act(host: &mut dyn VoiceCallHost, event: Event, tx: &mut Tx) {
    dispatch(host, event);
    tx.animated();
}

/// Goes to the session of the call, where its question waits.
pub(crate) fn show(host: &mut dyn VoiceCallHost, tx: &mut Tx) {
    let Some(session) = host.voice_call().state.call().map(|call| call.start.session.clone()) else { return };
    host.show_voice_call_session(&session, tx);
}

/// Each frame with mail: takes what the program said since the last one.
pub fn poll(host: &mut dyn VoiceCallHost) -> bool {
    if !host.voice_call().needs_poll() {
        return false;
    }
    let mail = host.voice_call().inbox.take();
    for (attempt, news) in mail {
        let event = match news {
            News::Said(out) => Event::Said(attempt, out),
            News::Gone(message) => Event::Gone(attempt, message),
        };
        dispatch(host, event);
    }
    true
}
