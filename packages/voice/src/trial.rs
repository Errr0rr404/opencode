//! Recorded speech in place of a microphone, so that a call can be tried, tested and shown on a
//! machine without one.

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::audio::HEAR_RATE;
use crate::audio::files::Caller;
use crate::audio::player::Player;
use crate::bench::{read_wav, trim, wait};
use crate::engine::{Line, Wires};

/// The voice counts as finished after this much silence.
const PAUSE: Duration = Duration::from_millis(1200);
/// How long the voice speaks before somebody talks over it.
const INTO: Duration = Duration::from_millis(1500);
const LIMIT: Duration = Duration::from_secs(60);
/// The call ends after this much silence behind the last step.
const END: Duration = Duration::from_secs(5);

/// "Please run the tests, and tell me what fails." and "How is it going?", made with Pocket TTS.
const REQUEST: &[u8] = include_bytes!("../assets/request.wav");
const STATUS: &[u8] = include_bytes!("../assets/status.wav");

#[derive(Debug, Clone, PartialEq)]
enum Step {
    /// Speaks once the voice is quiet.
    Say(String, Vec<f32>),
    /// Talks over the voice.
    Over(String, Vec<f32>),
    Wait(Duration),
}

#[derive(Clone)]
pub struct Trial {
    steps: Vec<Step>,
    echo: f32,
    caller: Arc<Mutex<Option<Caller>>>,
}

impl Trial {
    /// A word is a wav file, `+` and a wav file to talk over the voice, or `wait:SECONDS`.
    /// Without words, two built-in recordings are used.
    pub fn new(words: &[String], echo: f32) -> Result<Self, String> {
        let load = |file: &str| Ok::<_, String>((file.to_string(), trim(&read_wav(Path::new(file))?).to_vec()));
        let mut steps = words
            .iter()
            .map(|word| {
                if let Some(seconds) = word.strip_prefix("wait:") {
                    let seconds: f64 = seconds.parse().map_err(|_| format!("not a number of seconds: {word}"))?;
                    return Duration::try_from_secs_f64(seconds).map(Step::Wait).map_err(|_| format!("not a number of seconds: {word}"));
                }
                match word.strip_prefix('+') {
                    Some(file) => load(file).map(|(name, samples)| Step::Over(name, samples)),
                    None => load(word).map(|(name, samples)| Step::Say(name, samples)),
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        if steps.is_empty() {
            let own = |name: &str, bytes| Step::Say(name.into(), trim(&pcm(bytes)).to_vec());
            steps = vec![own("request", REQUEST), Step::Wait(Duration::from_secs(2)), own("status", STATUS)];
        }
        Ok(Self { steps, echo, caller: Arc::default() })
    }

    /// Opens the line for `Engine::run`. `note` gets a line for every delay, `over` runs after the last step.
    pub fn open(&self, wires: &Wires, mut note: impl FnMut(String) + Send + 'static, over: impl FnOnce() + Send + 'static) -> Result<Line, String> {
        let player = Player::new(HEAR_RATE, wires.played());
        let caller = Caller::connect(player.clone(), self.echo, wires.mic());
        *self.caller.lock().unwrap() = Some(caller.clone());
        let steps = self.steps.clone();
        std::thread::spawn(move || {
            // The greeting comes first.
            wait(LIMIT, || caller.audible_since(Instant::now() - LIMIT));
            for step in &steps {
                play(&caller, step, &mut note);
            }
            wait(LIMIT * 5, || (caller.silent_for() > END).then_some(()));
            over();
        });
        Ok(Line { player, keep: Box::new(()) })
    }

    /// Writes the caller to the left channel and the voice to the right one.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let caller = self.caller.lock().unwrap().clone().ok_or("the call never started, so there is no recording")?;
        caller.hang_up();
        let (heard, said) = caller.recording();
        let samples: Vec<f32> = heard.iter().zip(&said).flat_map(|(heard, said)| [*heard, *said]).collect();
        write_wav(path, &samples, 2, HEAR_RATE)
    }
}

fn play(caller: &Caller, step: &Step, note: &mut impl FnMut(String)) {
    let speak = |samples: &[f32]| {
        caller.say(samples);
        wait(LIMIT, || caller.finished())
    };
    match step {
        Step::Wait(time) => std::thread::sleep(*time),
        Step::Say(name, samples) => {
            wait(LIMIT, || (caller.silent_for() > PAUSE).then_some(()));
            let Some(end) = speak(samples) else { return };
            match wait(LIMIT, || caller.audible_since(end)) {
                Some(sound) => note(format!("{name}: first sound {} ms after the last word", (sound - end).as_millis())),
                None => note(format!("{name}: no answer")),
            }
        }
        Step::Over(name, samples) => {
            wait(LIMIT, || (caller.silent_for() < Duration::from_millis(100)).then_some(()));
            std::thread::sleep(INTO);
            let begun = Instant::now();
            caller.say(samples);
            let silence = Duration::from_millis(300);
            let quiet = wait(LIMIT, || (caller.silent_for() > silence).then(|| Instant::now().checked_sub(silence)).flatten());
            wait(LIMIT, || caller.finished());
            note(quiet.map_or_else(
                || format!("{name}: the voice did not stop"),
                |quiet| format!("{name}: the voice stopped {} ms after the caller began to talk over it", quiet.saturating_duration_since(begun).as_millis()),
            ));
        }
    }
}

/// The samples of a 16-bit mono file made by `write_wav` at `HEAR_RATE`.
fn pcm(wav: &[u8]) -> Vec<f32> {
    wav[44..].chunks_exact(2).map(|bytes| f32::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32_768.0).collect()
}

pub fn write_wav(path: &Path, samples: &[f32], channels: u16, rate: u32) -> Result<(), String> {
    let size = u32::try_from(samples.len() * 2).map_err(|_| "the recording is too long")?;
    let mut bytes = Vec::with_capacity(44 + samples.len() * 2);
    bytes.extend(b"RIFF");
    bytes.extend((36 + size).to_le_bytes());
    bytes.extend(b"WAVEfmt ");
    bytes.extend(16u32.to_le_bytes());
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(channels.to_le_bytes());
    bytes.extend(rate.to_le_bytes());
    bytes.extend((rate * u32::from(channels) * 2).to_le_bytes());
    bytes.extend((channels * 2).to_le_bytes());
    bytes.extend(16u16.to_le_bytes());
    bytes.extend(b"data");
    bytes.extend(size.to_le_bytes());
    bytes.extend(samples.iter().flat_map(|sample| ((sample.clamp(-1.0, 1.0) * 32_767.0) as i16).to_le_bytes()));
    std::fs::File::create(path).and_then(|mut file| file.write_all(&bytes)).map_err(|error| format!("could not write {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_is_read_from_words() {
        let trial = Trial::new(&["wait:1.5".into()], 0.0).unwrap();
        assert_eq!(trial.steps, [Step::Wait(Duration::from_millis(1500))]);
        assert!(Trial::new(&["wait:-1".into()], 0.0).is_err());
        assert!(Trial::new(&["+/no/such/file.wav".into()], 0.0).is_err());
    }

    #[test]
    fn the_built_in_recordings_hold_speech() {
        for wav in [REQUEST, STATUS] {
            let samples = pcm(wav);
            assert!(samples.len() > HEAR_RATE as usize / 2);
            assert!(samples.iter().any(|sample| sample.abs() > 0.1));
        }
    }
}
