//! Measures the delay the voice layer adds, with recorded speech, the real local models and a
//! scripted session whose own thinking time is known.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sherpa_onnx::{LinearResampler, Wave};

use crate::audio::files::Caller;
use crate::audio::{FRAME, HEAR_RATE};
use crate::engine::{self, Engine, Line};
use crate::protocol::{In, Out, Settings, Start, Who};
use crate::rehearsal::{Beat, Rehearsal, SESSION};

const REPLY: &str = "I found the cause in the date parser. The fix is one line, and I'm running the tests now.";
/// Give up on a turn after this long.
const LIMIT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone)]
pub struct Turn {
    pub name: String,
    pub heard: String,
    /// How many requests the recording became. More than one means a pause was taken for the end.
    pub prompts: usize,
    /// The request went out while the recording still ran: there was noise after the last word, so
    /// the real end of speech is not known and the times below say nothing.
    pub early: bool,
    /// End of speech until the request reached the session.
    pub hear_ms: u64,
    /// End of speech until the voice answered at all ("On it.").
    pub first_sound_ms: u64,
    /// First text of the session's answer until its first sound.
    pub speak_ms: u64,
}

impl Turn {
    /// Everything between the last word and the spoken answer that is not the session's own time.
    pub fn added_ms(&self) -> u64 {
        self.hear_ms + self.speak_ms
    }
}

/// Reads a wav file as mono sound at `HEAR_RATE`.
pub fn read_wav(path: &Path) -> Result<Vec<f32>, String> {
    let wave = Wave::read(&path.to_string_lossy()).ok_or_else(|| format!("could not read {}", path.display()))?;
    resample(wave.samples(), wave.sample_rate() as u32)
}

/// Converts mono sound to `HEAR_RATE`.
pub fn resample(samples: &[f32], rate: u32) -> Result<Vec<f32>, String> {
    if rate == HEAR_RATE {
        return Ok(samples.to_vec());
    }
    let resampler = LinearResampler::create(rate as i32, HEAR_RATE as i32).ok_or("could not convert the sample rate")?;
    Ok(resampler.resample(samples, true))
}

/// Cuts a recording at its last word, so that the moment it ends is the moment the speaker stopped.
/// A quiet last consonant may be cut too, which can only make the result look worse.
pub fn trim(samples: &[f32]) -> &[f32] {
    let loud: Vec<f32> = samples.chunks(FRAME).map(|frame| (frame.iter().map(|sample| sample * sample).sum::<f32>() / frame.len() as f32).sqrt()).collect();
    let mut sorted = loud.clone();
    sorted.sort_by(f32::total_cmp);
    let speech = sorted.get(sorted.len() * 95 / 100).copied().unwrap_or(0.0) * 0.1;
    let from = loud.iter().position(|power| *power > speech).unwrap_or(0).saturating_sub(10);
    let to = loud.iter().rposition(|power| *power > speech).map_or(loud.len(), |last| last + 1);
    &samples[from * FRAME..(to * FRAME).min(samples.len())]
}

/// Plays the recordings into one call, one after another. `think` is the session's own time to its first word.
pub fn run(settings: &Settings, recordings: &[(String, Vec<f32>)], think: Duration, echo: f32, mut done: impl FnMut(&Turn)) -> Result<Vec<Turn>, String> {
    let server = Rehearsal::start(move |_| Beat::reply(REPLY, think.as_millis() as u64, 25));
    let start = Start { server: server.address(), session: SESSION.into(), settings: settings.clone() };
    let events: Arc<Mutex<Vec<(Instant, Out)>>> = Arc::default();
    let caller: Arc<Mutex<Option<Caller>>> = Arc::default();
    let call = Engine::default();
    let handle = call.handle();
    let thread = {
        let (events, caller, settings) = (events.clone(), caller.clone(), settings.clone());
        std::thread::spawn(move || {
            let open = |wires: &engine::Wires| {
                let player = crate::audio::player::Player::new(HEAR_RATE, wires.played());
                *caller.lock().unwrap() = Some(Caller::connect(player.clone(), echo, wires.mic()));
                Ok(Line { player, keep: Box::new(()) })
            };
            call.run(&start, |report| engine::provider(&settings, report), open, |event| events.lock().unwrap().push((Instant::now(), event)));
        })
    };
    let caller = wait(Duration::from_secs(60), || caller.lock().unwrap().clone()).ok_or_else(|| format!("the call did not start: {:?}", events.lock().unwrap()))?;
    let said = |since: Instant, reply: bool| {
        let events = events.lock().unwrap();
        events.iter().find(|(at, event)| *at >= since && matches!(event, Out::Caption { who: Who::Agent, text, .. } if !reply || REPLY.starts_with(text.as_str()))).map(|(at, _)| *at)
    };
    let quiet = || wait(LIMIT, || (caller.silent_for() > Duration::from_millis(600)).then_some(()));
    wait(LIMIT, || said(Instant::now() - LIMIT, false));
    quiet();

    let mut turns = Vec::new();
    for (name, samples) in recordings {
        let (before, texts) = (server.prompts().len(), server.first_text().len());
        let begun = Instant::now();
        caller.say(samples);
        let end = wait(LIMIT * 3, || caller.finished()).ok_or("the recording did not end")?;
        let reply = wait(LIMIT, || said(end, true));
        let prompts = server.prompts()[before..].to_vec();
        let (Some(reply), Some((sent, _)), Some(text)) = (reply, prompts.last(), server.first_text().get(texts..).and_then(<[_]>::last).copied()) else {
            let spoken = said(begun, true).is_some();
            let events = events.lock().unwrap();
            let course: Vec<_> = events
                .iter()
                .filter(|(at, event)| *at >= begun && !matches!(event, Out::Level { .. }))
                .map(|(at, event)| format!("{} ms {event:?}", at.saturating_duration_since(end).as_millis() as i64 - end.saturating_duration_since(*at).as_millis() as i64))
                .collect();
            let connections = server.requests().iter().filter(|request| request.ends_with("/api/event")).count();
            let what = if prompts.is_empty() {
                "not passed on as a request"
            } else if spoken {
                "answered before the recording ended, not measured"
            } else {
                "passed on, but the answer was not spoken"
            };
            eprintln!("{name}: {what} ({connections} connections so far): {course:#?}");
            drop(events);
            quiet();
            continue;
        };
        let sound = wait(LIMIT, || caller.audible_since(reply)).ok_or("the answer was not audible")?;
        let ack = said(begun, false).and_then(|at| caller.audible_since(at)).unwrap_or(sound);
        let ms = |from: Instant, to: Instant| to.saturating_duration_since(from).as_millis() as u64;
        let turn = Turn {
            name: name.clone(),
            heard: prompts.iter().map(|(_, text)| text.as_str()).collect::<Vec<_>>().join(" | "),
            prompts: prompts.len(),
            early: *sent < end,
            hear_ms: ms(end, *sent),
            first_sound_ms: ms(end, ack),
            speak_ms: ms(text, sound),
        };
        done(&turn);
        turns.push(turn);
        std::thread::sleep(Duration::from_millis(800));
        handle.command(In::Quiet);
        quiet();
    }
    handle.command(In::Hangup);
    let _ = thread.join();
    caller.hang_up();
    Ok(turns)
}

pub fn median(mut values: Vec<u64>) -> u64 {
    values.sort_unstable();
    values.get(values.len() / 2).copied().unwrap_or(0)
}

pub(crate) fn wait<T>(limit: Duration, mut ready: impl FnMut() -> Option<T>) -> Option<T> {
    let start = Instant::now();
    loop {
        if let Some(value) = ready() {
            return Some(value);
        }
        if start.elapsed() > limit {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
