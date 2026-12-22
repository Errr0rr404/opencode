//! Everything on this machine: voice activity (Silero), recognition (Parakeet), speech (Pocket TTS).

mod endpoint;
mod listener;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};

use sherpa_onnx::{GenerationConfig, OfflineTts, OfflineTtsConfig, OfflineTtsPocketModelConfig, Wave};

use super::{Event, Provider, Report};
use crate::audio::SAY_RATE;
use crate::call::Voice;
use crate::models::Models;

/// More of the sample voice than this does not make the voice better, only slower to load.
const VOICE_SECONDS: usize = 12;
/// The speech model works in frames of 80 ms.
const FRAME_SAMPLES: usize = SAY_RATE as usize * 80 / 1000;
/// Lines with a limit up to this are made whole before they are heard, so a bad one can be made again.
const SHORT_FRAMES: usize = 60;
const TRIES: usize = 3;

pub struct Local {
    frames: mpsc::Sender<Vec<f32>>,
    lines: mpsc::Sender<(u64, u64, String)>,
    /// Counts the times the voice was stopped; speech made for an older count is thrown away.
    stops: Arc<AtomicU64>,
}

impl Local {
    /// Loads the models in the background and reports `Ready`.
    pub fn start(models: &Models, report: Report) -> Result<Self, String> {
        if models.missing_bytes() > 0 {
            return Err("The voice models are not on this computer yet.".into());
        }
        let vad = models.vad()?;
        let stt_dir = models.path("stt");
        let tts_dir = models.path("tts");
        let threads = threads();
        let (frames, frames_rx) = mpsc::channel();
        let (lines, lines_rx) = mpsc::channel::<(u64, u64, String)>();
        let stops = Arc::new(AtomicU64::new(0));
        let voice_stops = stops.clone();
        std::thread::spawn(move || {
            let speech = std::thread::spawn(move || Speaker::load(&tts_dir, threads));
            let ears = listener::Listener::load(&vad, &stt_dir, threads, report.clone());
            match (ears, speech.join().unwrap_or_else(|_| Err("The voice could not be loaded.".into()))) {
                (Ok(ears), Ok(speaker)) => {
                    let talk = report.clone();
                    std::thread::spawn(move || speaker.run(&lines_rx, &voice_stops, &talk));
                    // What was said while the models were loading is not an answer to anything.
                    while frames_rx.try_recv().is_ok() {}
                    report(Event::Ready);
                    ears.run(&frames_rx);
                }
                (Err(error), _) | (_, Err(error)) => report(Event::Failed(error)),
            }
        });
        Ok(Self { frames, lines, stops })
    }
}

/// Four threads are the best trade on laptops: more gain little and slow the user's build down.
fn threads() -> i32 {
    std::thread::available_parallelism().map_or(2, |count| count.get() / 2).clamp(1, 4) as i32
}

impl Provider for Local {
    fn voice(&self) -> Voice {
        Voice::Reads
    }

    fn hear(&mut self, frame: &[f32]) {
        let _ = self.frames.send(frame.to_vec());
    }

    fn speak(&mut self, id: u64, text: &str) {
        let _ = self.lines.send((self.stops.load(Ordering::SeqCst), id, text.into()));
    }

    fn stop_speaking(&mut self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
    }

    fn notify(&mut self, _: &str) {}

    fn tool_result(&mut self, _: &str, _: &str) {}
}

pub struct Speaker {
    tts: OfflineTts,
    voice: Vec<f32>,
    voice_rate: i32,
}

impl Speaker {
    pub fn load(dir: &str, threads: i32) -> Result<Self, String> {
        Self::with_voice(dir, &format!("{dir}/voice.wav"), threads)
    }

    pub fn with_voice(dir: &str, voice: &str, threads: i32) -> Result<Self, String> {
        let path = |name: &str| Some(format!("{dir}/{name}"));
        let mut config = OfflineTtsConfig::default();
        config.model.pocket = OfflineTtsPocketModelConfig {
            lm_flow: path("lm_flow.int8.onnx"),
            lm_main: path("lm_main.int8.onnx"),
            encoder: path("encoder.onnx"),
            decoder: path("decoder.int8.onnx"),
            text_conditioner: path("text_conditioner.onnx"),
            vocab_json: path("vocab.json"),
            token_scores_json: path("token_scores.json"),
            voice_embedding_cache_capacity: 1,
        };
        config.model.num_threads = threads;
        let tts = OfflineTts::create(&config).ok_or("The voice could not be loaded.")?;
        let wave = Wave::read(voice).ok_or("The sample of the voice could not be read.")?;
        let length = wave.samples().len().min(wave.sample_rate() as usize * VOICE_SECONDS);
        let speaker = Self { tts, voice: wave.samples()[..length].to_vec(), voice_rate: wave.sample_rate() };
        // The first sentence is slow; nobody should be waiting for it.
        speaker.speak("Hello.", |_| true);
        Ok(speaker)
    }

    /// Makes speech at `SAY_RATE`, piece by piece, until `say` returns false.
    pub fn speak(&self, text: &str, mut say: impl FnMut(&[f32]) -> bool + 'static) {
        let most = most_frames(text);
        if most > SHORT_FRAMES {
            self.generate(text, most, say);
            return;
        }
        let samples = until_it_ends(most, || {
            let (tx, rx) = mpsc::channel();
            self.generate(text, most, move |samples| tx.send(samples.to_vec()).is_ok());
            rx.try_iter().flatten().collect()
        });
        say(&samples);
    }

    fn generate(&self, text: &str, most: usize, mut say: impl FnMut(&[f32]) -> bool + 'static) {
        let config = GenerationConfig {
            reference_audio: Some(self.voice.clone()),
            reference_sample_rate: self.voice_rate,
            num_steps: 1,
            extra: Some([("max_frames".to_string(), most.into())].into()),
            ..Default::default()
        };
        debug_assert_eq!(self.tts.sample_rate(), SAY_RATE as i32);
        let _ = self.tts.generate_with_config(text, &config, Some(move |samples: &[f32], _: f32| say(samples)));
    }

    fn run(&self, lines: &mpsc::Receiver<(u64, u64, String)>, stops: &Arc<AtomicU64>, report: &Report) {
        for (count, id, text) in lines {
            if stops.load(Ordering::SeqCst) != count {
                continue;
            }
            let (say_stops, say_report) = (stops.clone(), report.clone());
            let mut begun = false;
            self.speak(&text, move |samples| {
                if say_stops.load(Ordering::SeqCst) != count {
                    return false;
                }
                let samples = if begun { samples } else { skip_silence(samples) };
                begun |= !samples.is_empty();
                say_report(Event::Audio { id, samples: samples.to_vec() });
                true
            });
            report(Event::AudioEnd { id });
        }
    }
}

/// More than anybody needs to say `text`. The library misses the end of a line when the model
/// signals it on the very first frame (about one "Okay." in eight) and then goes on for 40 seconds.
fn most_frames(text: &str) -> usize {
    // Digits, capitals and signs may be read out as whole words.
    let letters: usize = text.chars().map(|char| if char.is_lowercase() || char.is_whitespace() { 2 } else { 8 }).sum();
    (letters + 10).min(500)
}

/// Makes a short line again when it ran into its limit. The model never says it the same way twice.
fn until_it_ends(most: usize, mut make: impl FnMut() -> Vec<f32>) -> Vec<f32> {
    let mut samples = make();
    for _ in 1..TRIES {
        if samples.len() < most * FRAME_SAMPLES {
            break;
        }
        samples = make();
    }
    samples
}

/// The model often starts with a breath of silence, which would only add to the delay.
fn skip_silence(samples: &[f32]) -> &[f32] {
    let keep = SAY_RATE as usize / 50;
    let first = samples.iter().position(|sample| sample.abs() > 0.01).unwrap_or(samples.len());
    &samples[first.saturating_sub(keep)..]
}

#[cfg(test)]
mod tests {
    use super::{FRAME_SAMPLES, SHORT_FRAMES, TRIES, most_frames, until_it_ends};

    #[test]
    fn a_line_gets_time_for_its_length_and_no_more() {
        assert!((20..=35).contains(&most_frames("Okay.")));
        assert!(most_frames("Got it.") <= SHORT_FRAMES);
        // Read out digit by digit this takes about five seconds.
        assert!(most_frames("It's 4155550132.") >= 5000 / 80);
        assert_eq!(most_frames(&"word ".repeat(200)), 500);
    }

    #[test]
    fn a_short_line_that_never_ends_is_made_again() {
        let mut lengths = vec![8 * FRAME_SAMPLES, 25 * FRAME_SAMPLES];
        assert_eq!(until_it_ends(25, || vec![0.0; lengths.pop().unwrap()]).len(), 8 * FRAME_SAMPLES);
        let mut made = 0;
        until_it_ends(25, || {
            made += 1;
            vec![0.0; 25 * FRAME_SAMPLES]
        });
        assert_eq!(made, TRIES);
    }

    #[test]
    fn leading_silence_is_dropped() {
        let mut samples = vec![0.0; 5000];
        samples.extend([0.5; 100]);
        assert_eq!(super::skip_silence(&samples).len(), 580);
        assert!(super::skip_silence(&[0.0; 100]).len() <= 100);
    }
}
