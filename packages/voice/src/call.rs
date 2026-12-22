//! The call itself as a state machine: every event goes in with a time, effects come out.
//!
//! Nothing here touches audio, threads or the network, so the rules of the conversation can be
//! tested without any of them. The session keeps doing the thinking; this decides what is said when.

use std::collections::VecDeque;

use crate::intent::{self, Context, Intent};
use crate::protocol::{Out, Phase, Who};
use crate::speech::Chunker;
use crate::status::{ServerEvent, Tracker};

/// Chunks handed to the voice ahead of time: the one playing and the one being synthesised.
const AHEAD: usize = 2;
/// Older narration waiting beyond this is dropped when the session moves on. It stays on screen.
const BACKLOG: usize = 2;
const THINKING_AFTER: u64 = 8_000;
const PROGRESS_EVERY: u64 = 25_000;
const REMIND_AFTER: u64 = 45_000;
const LONG_TASK: u64 = 20_000;
const LOST_AFTER: u64 = 6_000;
/// Two halves of one sentence, split by a pause, need only one "okay".
const ACK_GAP: u64 = 4_000;
const GOODBYE_LIMIT: u64 = 2_500;
/// How long a provider that speaks for itself may take to start on the news it was given.
const ANSWER_LIMIT: u64 = 4_000;
/// What the voice said this recently can come back through the microphone.
const ECHO_LINES: usize = 4;

pub const APPROVAL_REFUSAL: &str = "I can't take that by voice. Please use the buttons on your screen.";

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// The voice provider is ready and the microphone is open.
    Ready,
    SpeechStarted,
    Partial(String),
    Final(String),
    /// The sound that started was not speech.
    NoSpeech,
    PlayStarted(u64),
    PlayDone(u64),
    /// What a provider that speaks for itself is saying.
    ProviderSaid { text: String, done: bool },
    ToolCall { id: String, name: String, text: String },
    Mute(bool),
    Quiet,
    Repeat,
    HangUp,
    Server(ServerEvent),
    PromptFailed,
    ProviderFailed(String),
    Tick,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Speak { id: u64, text: String },
    Pause,
    Resume,
    /// Drop everything that was handed over to be spoken.
    StopSpeaking,
    /// News for a provider that speaks for itself.
    Notify(String),
    ToolResult { id: String, text: String },
    Prompt(String),
    Interrupt,
    SetMute(bool),
    Emit(Out),
    End(String),
}

/// Who turns text into speech.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Voice {
    /// The provider reads exactly what it is given (recogniser + synthesiser).
    Reads,
    /// The provider holds the conversation itself and is told the news (speech-to-speech).
    Converses,
}

#[derive(Debug, Clone, PartialEq)]
struct Line {
    id: u64,
    text: String,
    /// Part of the session's own answer, not a remark of the voice layer.
    reply: bool,
}

pub struct Call {
    voice: Voice,
    now: u64,
    ready: bool,
    muted: bool,
    next_id: u64,
    tracker: Tracker,
    chunker: Chunker,
    part_len: usize,
    /// The user talked over this answer: the rest of it is kept, not spoken.
    silenced: bool,
    queue: VecDeque<Line>,
    ahead: VecDeque<Line>,
    playing: bool,
    user_talking: bool,
    held: Vec<String>,
    last_reply: Vec<String>,
    recent: VecDeque<String>,
    spoke_in_run: bool,
    prompted_at: Option<u64>,
    awaiting: bool,
    /// When a provider that speaks for itself last got news, until it says something.
    told_at: Option<u64>,
    quiet_since: u64,
    progress_at: u64,
    remind_at: Option<u64>,
    lost_at: Option<u64>,
    lost_said: bool,
    ending: Option<u64>,
    user_caption: Option<u64>,
    agent_caption: Option<u64>,
    agent_text: String,
    phase: Option<(Phase, bool)>,
    out: Vec<Effect>,
}

impl Call {
    pub fn new(voice: Voice) -> Self {
        Self {
            voice,
            now: 0,
            ready: false,
            muted: false,
            next_id: 1,
            tracker: Tracker::default(),
            chunker: Chunker::default(),
            part_len: 0,
            silenced: false,
            queue: VecDeque::new(),
            ahead: VecDeque::new(),
            playing: false,
            user_talking: false,
            held: Vec::new(),
            last_reply: Vec::new(),
            recent: VecDeque::new(),
            spoke_in_run: false,
            prompted_at: None,
            awaiting: false,
            told_at: None,
            quiet_since: 0,
            progress_at: 0,
            remind_at: None,
            lost_at: None,
            lost_said: false,
            ending: None,
            user_caption: None,
            agent_caption: None,
            agent_text: String::new(),
            phase: None,
            out: Vec::new(),
        }
    }

    pub fn step(&mut self, input: Input, now: u64) -> Vec<Effect> {
        self.now = now;
        match input {
            Input::Ready => {
                self.ready = true;
                self.quiet_since = now;
                match self.voice {
                    Voice::Reads => self.say(if self.tracker.working() { "Hi. I'm in the middle of something, but go ahead." } else { "Hi. What are we working on?" }),
                    Voice::Converses => self.say("The call has just started. Greet the user in one short sentence."),
                }
            }
            Input::SpeechStarted => {
                self.user_talking = true;
                if self.voice == Voice::Reads {
                    self.out.push(Effect::Pause);
                }
            }
            Input::NoSpeech => self.listen_on(),
            Input::Partial(text) => self.user_caption(&text, false),
            Input::Final(text) => self.heard(&text),
            Input::PlayStarted(id) => self.play_started(id),
            Input::PlayDone(id) => self.play_done(id),
            Input::ProviderSaid { text, done } => self.provider_said(&text, done),
            Input::ToolCall { id, name, text } => {
                let text = self.tool(&name, &text);
                self.out.push(Effect::ToolResult { id, text });
            }
            Input::Mute(on) => self.muted = on,
            Input::Quiet => self.cut(),
            Input::Repeat => self.repeat(),
            Input::HangUp => self.end("hangup"),
            Input::Server(event) => self.server(event),
            Input::PromptFailed => {
                self.awaiting = false;
                self.say("I couldn't pass that on to the session. Please try again.");
            }
            Input::ProviderFailed(message) => {
                self.out.push(Effect::Emit(Out::Error { message }));
                self.end("error");
            }
            Input::Tick => self.tick(),
        }
        if matches!(self.ending, Some(at) if self.speaking() && now < at) {
            // The goodbye is still being said.
        } else if self.ending.take().is_some() {
            self.end("hangup");
        }
        self.pump();
        self.report_phase();
        std::mem::take(&mut self.out)
    }

    pub fn voice(&self) -> Voice {
        self.voice
    }

    pub fn muted(&self) -> bool {
        self.muted
    }

    fn speaking(&self) -> bool {
        self.playing || !self.ahead.is_empty() || !self.queue.is_empty()
    }

    fn end(&mut self, reason: &str) {
        self.queue.clear();
        self.out.push(Effect::End(reason.into()));
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    // ---- what the user says

    fn heard(&mut self, text: &str) {
        if self.voice == Voice::Converses {
            // The provider decides what to do with it; here it is only a caption.
            self.user_caption(text, true);
            self.user_talking = false;
            return;
        }
        let spoken = self.recent.iter().cloned().collect::<Vec<_>>().join(" ");
        let cx = Context { speaking: self.speaking(), working: self.tracker.working() || self.awaiting, waiting: self.tracker.waiting(), held: !self.held.is_empty() || self.queue.iter().any(|line| line.reply) };
        if cx.speaking && intent::looks_like_echo(text, &spoken) {
            self.drop_user_caption();
            self.listen_on();
            return;
        }
        let intent = intent::route(text, cx);
        if intent == Intent::Ignore {
            self.drop_user_caption();
            self.listen_on();
            return;
        }
        self.user_caption(text, true);
        self.cut();
        self.listen_on();
        match intent {
            Intent::Status => {
                let answer = self.tracker.answer(self.now);
                self.say(&answer);
            }
            Intent::Quiet | Intent::Ignore => {}
            Intent::StopTask => {
                self.held.clear();
                self.out.push(Effect::Interrupt);
            }
            Intent::Repeat => self.repeat(),
            Intent::More => self.more(),
            Intent::Mute => {
                self.muted = true;
                self.out.push(Effect::SetMute(true));
                self.say("You're muted. I'll keep you posted.");
            }
            Intent::HangUp => {
                self.say("Bye.");
                self.ending = Some(self.now + GOODBYE_LIMIT);
            }
            Intent::Decision => self.say(APPROVAL_REFUSAL),
            Intent::Prompt(text) => self.prompt(text),
        }
    }

    fn prompt(&mut self, text: String) {
        let busy = self.tracker.working() || self.awaiting;
        let recent = self.prompted_at.is_some_and(|at| self.now.saturating_sub(at) < ACK_GAP);
        self.held.clear();
        self.send(text);
        if !recent {
            const ACKS: [&str; 4] = ["Will do.", "On it.", "Sure.", "Got it."];
            self.say(if busy { "Okay, passing that on." } else { ACKS[self.next_id as usize % ACKS.len()] });
        }
    }

    fn send(&mut self, text: String) {
        self.prompted_at = Some(self.now);
        self.awaiting = true;
        // Nothing was said about this request yet, whatever the last answer was.
        self.spoke_in_run = false;
        self.progress_at = self.now + PROGRESS_EVERY;
        self.out.push(Effect::Prompt(text));
    }

    /// Stops the voice and keeps what it had left to say.
    fn cut(&mut self) {
        // What was handed over but not heard goes back; the line that was playing is said from its start.
        let rest: Vec<String> = self.ahead.drain(..).chain(self.queue.drain(..)).filter(|line| line.reply).map(|line| line.text).collect();
        if !rest.is_empty() {
            self.held = rest;
        }
        self.silenced = true;
        self.playing = false;
        self.out.push(Effect::StopSpeaking);
    }

    fn listen_on(&mut self) {
        self.user_talking = false;
        self.quiet_since = self.now;
        if self.voice == Voice::Reads {
            self.out.push(Effect::Resume);
        }
    }

    fn repeat(&mut self) {
        self.cut();
        let lines = std::mem::take(&mut self.last_reply);
        if lines.is_empty() {
            self.say("I haven't said anything yet.");
            return;
        }
        for line in lines {
            self.reply(line);
        }
    }

    fn more(&mut self) {
        let held = std::mem::take(&mut self.held);
        self.silenced = false;
        for line in held {
            self.reply(line);
        }
    }

    // ---- what a self-speaking provider asks for

    fn tool(&mut self, name: &str, text: &str) -> String {
        match name {
            "send_to_session" => {
                if self.tracker.waiting() && intent::sounds_like_decision(text) {
                    return "Not sent. An approval can't be given by voice. Tell the user to use the buttons on the screen.".into();
                }
                if text.trim().is_empty() {
                    return "Nothing was sent: the request was empty.".into();
                }
                self.send(text.trim().into());
                "Sent. The session is working on it. You will be told what it answers; don't guess the result.".into()
            }
            "session_status" => self.tracker.answer(self.now),
            "stop_session" => {
                if !self.tracker.working() && !self.awaiting {
                    return "Nothing is running.".into();
                }
                self.out.push(Effect::Interrupt);
                "Stopping.".into()
            }
            _ => "Unknown tool.".into(),
        }
    }

    fn provider_said(&mut self, text: &str, done: bool) {
        let id = match self.agent_caption {
            Some(id) => id,
            None => {
                let id = self.id();
                self.agent_caption = Some(id);
                id
            }
        };
        self.agent_text.push_str(text);
        let caption = self.agent_text.trim();
        if !caption.is_empty() {
            self.out.push(Effect::Emit(Out::Caption { id, who: Who::Agent, text: caption.into(), done }));
        }
        if done {
            self.agent_caption = None;
            self.agent_text.clear();
        }
    }

    // ---- what the session does

    fn server(&mut self, event: ServerEvent) {
        let worked = self.tracker.worked_ms(self.now);
        let was_working = self.tracker.working();
        let was_waiting = self.tracker.waiting();
        let known = matches!(&event, ServerEvent::DecisionAsked { id, .. } if self.tracker.asked(id));
        self.tracker.apply(&event, self.now);
        match event {
            ServerEvent::Connected { working } => {
                let lost = self.lost_at.take().is_some();
                let said = std::mem::take(&mut self.lost_said);
                if lost && !working && (was_working || self.awaiting) {
                    // Events are not replayed, so an answer given in the gap would never be heard.
                    self.awaiting = false;
                    self.say("I lost the connection for a moment and may have missed the answer. It's on your screen.");
                } else if said {
                    self.say("I'm connected again.");
                }
            }
            ServerEvent::Disconnected => {
                self.lost_at.get_or_insert(self.now);
            }
            ServerEvent::Started => {
                if !was_working {
                    self.spoke_in_run = false;
                    self.progress_at = self.now + PROGRESS_EVERY;
                }
                self.awaiting = false;
            }
            ServerEvent::TextStarted => self.begin_part(),
            ServerEvent::TextDelta(delta) => {
                self.part_len += delta.len();
                let lines = self.chunker.push(&delta);
                self.reply_lines(lines);
            }
            ServerEvent::TextEnded(text) => {
                // After a reconnect the deltas are gone, but the whole text still arrives here.
                let mut lines = if self.part_len == 0 { self.chunker.push(&text) } else { Vec::new() };
                lines.extend(self.chunker.finish());
                self.reply_lines(lines);
                self.held.extend(self.chunker.take_held());
                self.chunker = Chunker::default();
                self.part_len = 0;
            }
            ServerEvent::Succeeded => {
                self.awaiting = false;
                if !self.spoke_in_run && !self.silenced {
                    self.say("Done.");
                } else if worked > LONG_TASK {
                    self.say("That's finished.");
                }
            }
            ServerEvent::Failed => {
                self.awaiting = false;
                self.drop_queued_replies();
                self.say("Something went wrong and I had to stop. The details are on your screen.");
            }
            ServerEvent::Interrupted { by_user } => {
                self.awaiting = false;
                self.drop_queued_replies();
                self.silenced = true;
                if by_user {
                    self.say("Stopped.");
                }
            }
            // Asked while the open ones were being listed.
            ServerEvent::DecisionAsked { .. } if known => {}
            ServerEvent::DecisionAsked { decision, .. } => {
                self.remind_at = Some(self.now + REMIND_AFTER);
                // It blocks the work, so it goes before any narration still waiting.
                self.say_first(&format!("{} Please use the buttons on your screen.", decision.ask()));
            }
            ServerEvent::DecisionDone { refused, .. } => {
                if was_waiting && !self.tracker.waiting() {
                    self.remind_at = None;
                    self.say(if refused { "Okay, I won't do that." } else { "Thanks, carrying on." });
                }
            }
            ServerEvent::ToolNamed { .. } | ServerEvent::ToolCalled { .. } | ServerEvent::ToolEnded { .. } => {}
        }
        if was_waiting != self.tracker.waiting() {
            self.out.push(Effect::Emit(Out::NeedsDecision { waiting: self.tracker.waiting() }));
        }
    }

    fn begin_part(&mut self) {
        self.silenced = false;
        self.chunker = Chunker::default();
        self.part_len = 0;
        self.last_reply.clear();
        if self.queue.iter().filter(|line| line.reply).count() > BACKLOG {
            self.drop_queued_replies();
        }
    }

    fn drop_queued_replies(&mut self) {
        self.queue.retain(|line| !line.reply);
    }

    fn reply_lines(&mut self, lines: Vec<String>) {
        for line in lines {
            if self.silenced {
                self.held.push(line);
            } else {
                self.reply(line);
            }
        }
    }

    // ---- speaking

    fn reply(&mut self, text: String) {
        self.spoke_in_run = true;
        self.last_reply.push(text.clone());
        let id = self.id();
        self.queue.push_back(Line { id, text, reply: true });
    }

    fn say(&mut self, text: &str) {
        let id = self.id();
        self.queue.push_back(Line { id, text: text.into(), reply: false });
    }

    fn say_first(&mut self, text: &str) {
        let id = self.id();
        self.queue.push_front(Line { id, text: text.into(), reply: false });
    }

    fn pump(&mut self) {
        if !self.ready || self.user_talking {
            return;
        }
        match self.voice {
            Voice::Reads => {
                while self.ahead.len() < AHEAD
                    && let Some(line) = self.queue.pop_front()
                {
                    self.out.push(Effect::Speak { id: line.id, text: line.text.clone() });
                    self.ahead.push_back(line);
                }
            }
            Voice::Converses => {
                // It is about to answer the last news; more now would only make it say everything twice.
                let answering = self.told_at.is_some_and(|at| self.now.saturating_sub(at) < ANSWER_LIMIT);
                if self.playing || answering || self.queue.is_empty() {
                    return;
                }
                self.told_at = Some(self.now);
                let news = self.queue.drain(..).map(|line| if line.reply { format!("[session] {}", line.text) } else { format!("[call] {}", line.text) }).collect::<Vec<_>>().join("\n");
                self.out.push(Effect::Notify(news));
                self.quiet_since = self.now;
            }
        }
    }

    fn play_started(&mut self, id: u64) {
        self.playing = true;
        self.told_at = None;
        let Some(line) = self.ahead.iter().find(|line| line.id == id) else { return };
        let text = line.text.clone();
        self.recent.push_back(text.clone());
        if self.recent.len() > ECHO_LINES {
            self.recent.pop_front();
        }
        self.out.push(Effect::Emit(Out::Caption { id, who: Who::Agent, text, done: true }));
    }

    fn play_done(&mut self, id: u64) {
        self.ahead.retain(|line| line.id != id);
        self.playing = false;
        self.quiet_since = self.now;
    }

    fn user_caption(&mut self, text: &str, done: bool) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let id = match self.user_caption {
            Some(id) => id,
            None => self.id(),
        };
        self.user_caption = (!done).then_some(id);
        self.out.push(Effect::Emit(Out::Caption { id, who: Who::User, text: text.into(), done }));
    }

    /// Takes back a caption that turned out to be noise or the voice itself.
    fn drop_user_caption(&mut self) {
        if let Some(id) = self.user_caption.take() {
            self.out.push(Effect::Emit(Out::Caption { id, who: Who::User, text: String::new(), done: true }));
        }
    }

    // ---- time

    fn tick(&mut self) {
        let now = self.now;
        if !self.lost_said && self.lost_at.is_some_and(|at| now.saturating_sub(at) > LOST_AFTER) {
            self.lost_said = true;
            self.say("I've lost the connection to the session. I'm trying to get it back.");
        }
        if !self.ready || self.speaking() || self.user_talking {
            return;
        }
        if self.tracker.waiting() {
            if self.remind_at.is_some_and(|at| now >= at) {
                self.remind_at = None;
                self.say("I'm still waiting for your answer on the screen.");
            }
            return;
        }
        if !self.tracker.working() && !self.awaiting {
            return;
        }
        if now >= self.progress_at {
            self.progress_at = now + PROGRESS_EVERY;
            if let Some(progress) = self.tracker.progress() {
                self.say(&progress);
                self.spoke_in_run = true;
            }
        } else if !self.spoke_in_run
            && now.saturating_sub(self.quiet_since) >= THINKING_AFTER
            && self.prompted_at.is_some_and(|at| now.saturating_sub(at) >= THINKING_AFTER)
        {
            // Once per request: a silent line sounds like a dropped call.
            self.prompted_at = None;
            let doing = self.tracker.progress().unwrap_or_else(|| "Still thinking.".into());
            self.say(&doing);
        }
    }

    fn report_phase(&mut self) {
        let phase = if !self.ready {
            Phase::Connecting
        } else if self.playing && !self.user_talking {
            Phase::Speaking
        } else if self.tracker.working() || self.awaiting {
            Phase::Thinking
        } else {
            Phase::Listening
        };
        if self.phase != Some((phase, self.muted)) {
            self.phase = Some((phase, self.muted));
            self.out.push(Effect::Emit(Out::State { phase, muted: self.muted }));
        }
    }
}

#[cfg(test)]
mod tests;
