//! Runs a call: carries events between the devices, the provider, the session and the app, and
//! leaves every decision to `call`.

use std::any::Any;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use crate::audio::player::{Played, Player};
use crate::audio::{device, level};
use crate::call::{Call, Effect, Input, Voice};
use crate::models::Models;
use crate::protocol::{In, Out, ProviderKind, Settings, Start};
use crate::provider::{Event, Provider, Report, bedrock, local};
use crate::server::Client;
use crate::status::ServerEvent;

const TICK: Duration = Duration::from_millis(100);
/// Hanging up must not wait for a slow server.
const FAREWELL: Duration = Duration::from_secs(2);

enum Msg {
    Provider(Event),
    Command(In),
    Server(ServerEvent),
    Played(Played),
    Mic(Vec<f32>),
    LineFailed(String),
    PromptFailed(String),
}

enum Job {
    Prompt(String),
    Interrupt,
}

/// The open microphone and loudspeaker.
pub struct Line {
    pub player: Player,
    /// Whatever has to stay alive as long as the line does.
    pub keep: Box<dyn Any>,
}

/// The engine's ends of the line, for whoever opens it.
pub struct Wires(mpsc::Sender<Msg>);

impl Wires {
    pub fn played(&self) -> impl FnMut(Played) + Send + 'static {
        let tx = self.0.clone();
        move |event| {
            let _ = tx.send(Msg::Played(event));
        }
    }

    pub fn mic(&self) -> impl FnMut(&[f32]) + Send + 'static {
        let tx = self.0.clone();
        move |frame| {
            let _ = tx.send(Msg::Mic(frame.to_vec()));
        }
    }

    pub fn failed(&self) -> impl Fn(String) + Send + Clone + 'static {
        let tx = self.0.clone();
        move |error| {
            let _ = tx.send(Msg::LineFailed(error));
        }
    }
}

pub fn devices(wires: &Wires) -> Result<Line, String> {
    let devices = device::Devices::open(wires.played(), wires.mic(), wires.failed())?;
    Ok(Line { player: devices.player.clone(), keep: Box::new(devices) })
}

pub fn provider(settings: &Settings, report: Report) -> Result<Box<dyn Provider>, String> {
    match settings.provider {
        ProviderKind::Local => Ok(Box::new(local::Local::start(&Models::at(&settings.local), report)?)),
        ProviderKind::Bedrock => bedrock::start(&settings.bedrock, report),
    }
}

/// Sends commands into a running call.
#[derive(Clone)]
pub struct Handle(mpsc::Sender<Msg>);

impl Handle {
    pub fn command(&self, command: In) {
        let _ = self.0.send(Msg::Command(command));
    }
}

pub struct Engine {
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
}

impl Default for Engine {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { tx, rx }
    }
}

impl Engine {
    pub fn handle(&self) -> Handle {
        Handle(self.tx.clone())
    }

    /// Returns when the call is over.
    pub fn run(self, start: &Start, provider: impl FnOnce(Report) -> Result<Box<dyn Provider>, String>, open: impl FnOnce(&Wires) -> Result<Line, String>, mut out: impl FnMut(Out)) {
        let ready = Client::new(&start.server, &start.session).and_then(|client| {
            let tx = self.tx.clone();
            Ok((client, provider(Arc::new(move |event| drop(tx.send(Msg::Provider(event)))))?))
        });
        let (client, provider) = match ready {
            Ok(parts) => parts,
            Err(message) => {
                out(Out::Error { message });
                out(Out::Ended { reason: "error".into() });
                return;
            }
        };
        let client = Arc::new(client);
        let stop = Arc::new(AtomicBool::new(false));
        {
            let (client, stop, tx) = (client.clone(), stop.clone(), self.tx.clone());
            std::thread::spawn(move || client.follow(&stop, |event| drop(tx.send(Msg::Server(event)))));
        }
        let (jobs, jobs_rx) = mpsc::channel();
        let (gone_tx, gone) = mpsc::channel();
        {
            let (client, tx) = (client.clone(), self.tx.clone());
            std::thread::spawn(move || {
                work(&client, &jobs_rx, &tx);
                let _ = gone_tx.send(());
            });
        }

        let mut run = Run {
            call: Call::new(provider.voice()),
            started: Instant::now(),
            provider,
            line: None,
            jobs,
            floor: 0,
            handed: 0,
            playing: None,
            loud: 0.0,
            levels: 0,
            ended: None,
        };
        let mut open = Some(open);
        let wires = Wires(self.tx.clone());
        while run.ended.is_none() {
            match self.rx.recv_timeout(TICK) {
                Ok(Msg::Provider(Event::Ready)) => {
                    let Some(open) = open.take() else { continue };
                    // The microphone opens only when somebody can listen to it.
                    match open(&wires) {
                        Ok(line) => {
                            run.line = Some(line);
                            run.input(Input::Ready, &mut out);
                        }
                        Err(error) => run.input(Input::ProviderFailed(error), &mut out),
                    }
                }
                Ok(message) => run.message(message, &mut out),
                Err(_) => {}
            }
            run.tick(&mut out);
        }
        let reason = run.ended.take().unwrap_or_default();
        stop.store(true, Ordering::Relaxed);
        // Closes the devices, the provider and the job queue, in that order.
        run.line = None;
        drop(run);
        let _ = gone.recv_timeout(FAREWELL);
        out(Out::Ended { reason });
    }
}

/// One thread talks to the server, so requests arrive in the order they were spoken.
fn work(client: &Client, jobs: &mpsc::Receiver<Job>, tx: &mpsc::Sender<Msg>) {
    // Without the note the answers are only less suited to listening.
    let _ = client.set_note(true);
    for job in jobs {
        let result = match job {
            Job::Prompt(text) => client.prompt(&text),
            Job::Interrupt => client.interrupt(),
        };
        if let Err(error) = result {
            let _ = tx.send(Msg::PromptFailed(error));
        }
    }
    let _ = client.set_note(false);
}

struct Run {
    call: Call,
    started: Instant,
    provider: Box<dyn Provider>,
    line: Option<Line>,
    jobs: mpsc::Sender<Job>,
    /// Sound with this id or a smaller one was cut off; what still arrives of it is thrown away.
    floor: u64,
    /// The highest id the provider was given or has used.
    handed: u64,
    playing: Option<u64>,
    loud: f32,
    levels: u32,
    ended: Option<String>,
}

impl Run {
    fn message(&mut self, message: Msg, out: &mut impl FnMut(Out)) {
        let input = match message {
            Msg::Mic(frame) => return self.mic(&frame, out),
            Msg::Command(command) => match command {
                In::Mute { on } => {
                    if on {
                        out(Out::Level { value: 0.0 });
                    }
                    Input::Mute(on)
                }
                In::Repeat => Input::Repeat,
                In::Quiet => Input::Quiet,
                In::Hangup => Input::HangUp,
                In::Start(_) | In::Download { .. } => return,
            },
            Msg::Server(event) => Input::Server(event),
            Msg::Played(Played::Started(id)) if id > self.floor => {
                self.playing = Some(id);
                Input::PlayStarted(id)
            }
            Msg::Played(Played::Done(id)) if id > self.floor => {
                self.playing = None;
                Input::PlayDone(id)
            }
            Msg::Played(_) => return,
            Msg::LineFailed(error) => Input::ProviderFailed(error),
            Msg::PromptFailed(error) => {
                out(Out::Notice { text: error });
                Input::PromptFailed
            }
            Msg::Provider(event) => match event {
                Event::Audio { id, samples } => {
                    self.handed = self.handed.max(id);
                    if id > self.floor
                        && let Some(line) = &self.line
                    {
                        line.player.push(id, &samples);
                    }
                    return;
                }
                Event::AudioEnd { id } => {
                    if id > self.floor
                        && let Some(line) = &self.line
                    {
                        line.player.end(id);
                    }
                    return;
                }
                Event::Interrupted => {
                    self.silence();
                    match self.playing.take() {
                        Some(id) => Input::PlayDone(id),
                        None => return,
                    }
                }
                Event::Ready => return,
                Event::SpeechStarted => Input::SpeechStarted,
                Event::Partial(text) => Input::Partial(text),
                Event::Final(text) => Input::Final(text),
                Event::NoSpeech => Input::NoSpeech,
                Event::Said { text, done } => Input::ProviderSaid { text, done },
                Event::ToolCall { id, name, text } => Input::ToolCall { id, name, text },
                Event::Failed(error) => Input::ProviderFailed(error),
            },
        };
        self.input(input, out);
    }

    fn mic(&mut self, frame: &[f32], out: &mut impl FnMut(Out)) {
        if self.call.muted() {
            // Silence instead of nothing: it ends a sentence, and Nova Sonic needs the stream to go on.
            self.provider.hear(&vec![0.0; frame.len()]);
            return;
        }
        self.provider.hear(frame);
        self.loud = self.loud.max(level(frame));
        self.levels += 1;
        if self.levels == 6 {
            out(Out::Level { value: (self.loud * 100.0).round() / 100.0 });
            (self.levels, self.loud) = (0, 0.0);
        }
    }

    fn silence(&mut self) {
        self.floor = self.handed;
        if let Some(line) = &self.line {
            line.player.clear();
        }
    }

    fn tick(&mut self, out: &mut impl FnMut(Out)) {
        self.input(Input::Tick, out);
    }

    fn input(&mut self, input: Input, out: &mut impl FnMut(Out)) {
        if self.ended.is_some() {
            return;
        }
        let now = self.started.elapsed().as_millis() as u64;
        for effect in self.call.step(input, now) {
            match effect {
                Effect::Speak { id, text } => {
                    self.handed = self.handed.max(id);
                    self.provider.speak(id, &text);
                }
                Effect::Pause | Effect::Resume => {
                    if let Some(line) = &self.line {
                        line.player.pause(effect == Effect::Pause);
                    }
                }
                Effect::StopSpeaking => {
                    self.provider.stop_speaking();
                    self.silence();
                    self.playing = None;
                }
                Effect::Notify(text) => self.provider.notify(&text),
                Effect::ToolResult { id, text } => self.provider.tool_result(&id, &text),
                Effect::Prompt(text) => drop(self.jobs.send(Job::Prompt(text))),
                Effect::Interrupt => drop(self.jobs.send(Job::Interrupt)),
                Effect::SetMute(on) => {
                    if on {
                        out(Out::Level { value: 0.0 });
                    }
                }
                Effect::Emit(event) => out(event),
                Effect::End(reason) => {
                    self.ended = Some(reason);
                    return;
                }
            }
        }
        debug_assert!(self.call.voice() == Voice::Converses || self.playing.is_none_or(|id| id > self.floor));
    }
}
