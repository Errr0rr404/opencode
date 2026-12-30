//! From raw microphone sound to clean 16 kHz frames: the loudspeaker's own voice, noise and rumble
//! are taken out, so the user can talk over the voice without headphones.

use std::collections::VecDeque;

use sherpa_onnx::LinearResampler;
use sonora::config::{EchoCanceller, EchoCanceller3Config, HighPassFilter, NoiseSuppression};
use sonora::{AudioProcessing, Config, StreamConfig};

use super::{FRAME, HEAR_RATE};

/// How much of the voice the canceller must hear before it knows the room. Until then the
/// microphone is shut while the voice speaks, or the call would answer its own greeting.
const LEARN: usize = HEAR_RATE as usize;
/// The last word is still in the room this long.
const TAIL: usize = HEAR_RATE as usize * 3 / 10;

/// 10 ms of microphone sound, cleaned for its two uses.
#[derive(Clone)]
pub struct Heard {
    /// Without any noise, to notice that somebody speaks.
    pub notice: [f32; FRAME],
    /// With every sound of the user kept, to read the words. Taking noise out costs short words.
    pub read: [f32; FRAME],
    /// Not even noise came from the microphone.
    pub dead: bool,
}

impl Heard {
    pub const SILENCE: Self = Self { notice: [0.0; FRAME], read: [0.0; FRAME], dead: false };
}

pub struct Ear {
    echo: AudioProcessing,
    noise: AudioProcessing,
    /// Without an echo the canceller only does harm: it takes the user for one.
    plain: AudioProcessing,
    coupling: Coupling,
    mic: Rate,
    speaker: Rate,
    learned: usize,
    /// How much longer the microphone stays shut.
    shut: usize,
}

/// How much of the loudspeaker reaches the microphone: next to nothing with headphones.
#[derive(Default)]
struct Coupling {
    speaker: f32,
    mic: f32,
    /// What the loudspeaker played lately. The echo may take this long to come back.
    recent: VecDeque<f32>,
    /// No more of the voice than this comes back, in dB.
    most: f32,
}

impl Coupling {
    /// The share of a new frame in the running levels, which span about 150 ms.
    const NEW: f32 = 0.07;
    const FRAMES: usize = 40;
    /// Quieter than this the voice says nothing about the room.
    const LOUD: f32 = 0.0002;
    const APART: f32 = -33.0;
    /// Forgets a room that changed within some seconds of speech.
    const FORGET: f32 = 0.01;

    fn power(frame: &[f32]) -> f32 {
        frame.iter().map(|sample| sample * sample).sum::<f32>() / frame.len() as f32
    }

    fn speaker(&mut self, frame: &[f32]) {
        self.speaker += (Self::power(frame) - self.speaker) * Self::NEW;
        self.recent.push_back(self.speaker);
        if self.recent.len() > Self::FRAMES {
            self.recent.pop_front();
        }
    }

    fn mic(&mut self, frame: &[f32]) {
        self.mic += (Self::power(frame) - self.mic) * Self::NEW;
        let played = self.recent.iter().copied().fold(f32::MAX, f32::min);
        if self.recent.len() == Self::FRAMES && played > Self::LOUD {
            // An echo would be at least this loud by now, whatever else can be heard.
            let level = 10.0 * (self.mic.max(1e-12) / played).log10();
            self.most = level.min(self.most + Self::FORGET);
        }
    }

    fn apart(&self) -> bool {
        self.most < Self::APART
    }
}

/// Lets the user through while the voice speaks. As shipped, the canceller prefers to be silent.
fn talk_over() -> EchoCanceller3Config {
    let mut config = EchoCanceller3Config::default();
    let suppressor = &mut config.suppressor;
    let nearend = &mut suppressor.dominant_nearend_detection;
    nearend.enr_threshold = 1.5;
    nearend.snr_threshold = 6.0;
    nearend.trigger_threshold = 3;
    nearend.hold_duration = 60;
    let normal = &mut suppressor.normal_tuning;
    normal.mask_lf.enr_transparent = 1.09;
    normal.mask_lf.enr_suppress = 1.6;
    for tuning in [&mut suppressor.normal_tuning, &mut suppressor.nearend_tuning] {
        tuning.mask_hf.enr_transparent = 0.5;
        tuning.mask_hf.enr_suppress = 1.0;
    }
    config
}

struct Rate {
    resampler: Option<LinearResampler>,
    waiting: VecDeque<f32>,
}

impl Rate {
    fn new(rate: u32) -> Self {
        Self {
            resampler: (rate != HEAR_RATE).then(|| LinearResampler::create(rate as i32, HEAR_RATE as i32)).flatten(),
            waiting: VecDeque::new(),
        }
    }

    fn add(&mut self, samples: &[f32]) {
        match &self.resampler {
            Some(resampler) => self.waiting.extend(resampler.resample(samples, false)),
            None => self.waiting.extend(samples),
        }
    }

    fn frame(&mut self) -> Option<[f32; FRAME]> {
        if self.waiting.len() < FRAME {
            return None;
        }
        let mut frame = [0.0; FRAME];
        for (slot, sample) in frame.iter_mut().zip(self.waiting.drain(..FRAME)) {
            *slot = sample;
        }
        Some(frame)
    }
}

impl Ear {
    pub fn new(mic_rate: u32, speaker_rate: u32) -> Self {
        let stream = StreamConfig::new(HEAR_RATE, 1);
        let build =
            |config: Config| AudioProcessing::builder().config(config).capture_config(stream).render_config(stream);
        let high_pass_filter = Some(HighPassFilter::default());
        let echo_canceller = Some(EchoCanceller::default());
        Self {
            echo: build(Config { echo_canceller, high_pass_filter: high_pass_filter.clone(), ..Default::default() })
                .echo_canceller3_config(talk_over())
                .build(),
            noise: build(Config { noise_suppression: Some(NoiseSuppression::default()), ..Default::default() }).build(),
            plain: build(Config { high_pass_filter, ..Default::default() }).build(),
            coupling: Coupling::default(),
            mic: Rate::new(mic_rate),
            speaker: Rate::new(speaker_rate),
            learned: 0,
            shut: 0,
        }
    }

    /// What the loudspeaker is playing. Must come before the microphone sound that contains it.
    pub fn speaker(&mut self, samples: &[f32]) {
        self.speaker.add(samples);
        while let Some(frame) = self.speaker.frame() {
            self.coupling.speaker(&frame);
            if self.learned < LEARN && frame.iter().any(|sample| sample.abs() > 0.001) {
                self.learned += FRAME;
                self.shut = TAIL;
            }
            let mut unused = [0.0; FRAME];
            let _ = self.echo.process_render_f32(&[&frame], &mut [&mut unused]);
        }
    }

    pub fn mic(&mut self, samples: &[f32], mut heard: impl FnMut(Heard)) {
        self.mic.add(samples);
        while let Some(frame) = self.mic.frame() {
            let dead = frame.iter().all(|sample| *sample == 0.0);
            self.coupling.mic(&frame);
            // Both always run, so that either can take over at any moment.
            let without_echo = pass(&mut self.echo, frame);
            let plain = pass(&mut self.plain, frame);
            let apart = self.coupling.apart();
            let read = if apart { plain } else { without_echo };
            let notice = pass(&mut self.noise, read);
            let shut = self.shut > 0;
            self.shut = self.shut.saturating_sub(FRAME);
            // With headphones there is nothing to learn, so the greeting can be talked over.
            heard(if shut && !apart { Heard { dead, ..Heard::SILENCE } } else { Heard { notice, read, dead } });
        }
    }
}

fn pass(through: &mut AudioProcessing, frame: [f32; FRAME]) -> [f32; FRAME] {
    let mut out = [0.0; FRAME];
    match through.process_capture_f32(&[&frame], &mut [&mut out]) {
        Ok(()) => out,
        Err(_) => frame,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Noise in bursts, loud enough to be a voice.
    fn voice(seconds: usize) -> Vec<f32> {
        let mut seed = 7u32;
        let mut smooth = 0.0;
        (0..seconds * HEAR_RATE as usize)
            .map(|at| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                smooth = smooth * 0.8 + ((seed >> 16) as f32 / 32_768.0 - 1.0) * 0.2;
                if at / 3_200 % 3 == 2 { 0.0 } else { smooth }
            })
            .collect()
    }

    #[test]
    fn the_own_voice_is_taken_out_of_the_microphone() {
        let mut ear = Ear::new(HEAR_RATE, HEAR_RATE);
        let said = voice(6);
        let delay = FRAME * 5;
        let (mut before, mut after) = (0.0, 0.0);
        for (at, frame) in said.as_chunks::<FRAME>().0.iter().enumerate() {
            let start = at * FRAME;
            let echo: Vec<f32> =
                (start..start + FRAME).map(|i| if i < delay { 0.0 } else { said[i - delay] * 0.4 }).collect();
            ear.speaker(frame);
            ear.mic(&echo, |heard| {
                before += echo.iter().map(|s| s * s).sum::<f32>();
                after += heard.notice.iter().map(|s| s * s).sum::<f32>();
            });
        }
        assert!(after < before / 100.0, "{after} of {before} is left");
    }

    /// Says something for `seconds` while the microphone gets `share` of it back after 200 ms.
    fn apart(share: f32, seconds: usize) -> bool {
        let mut ear = Ear::new(HEAR_RATE, HEAR_RATE);
        let said = voice(seconds);
        let delay = FRAME * 20;
        for (at, frame) in said.as_chunks::<FRAME>().0.iter().enumerate() {
            let start = at * FRAME;
            let back: Vec<f32> = (start..start + FRAME)
                .map(|i| if i < delay { 0.0 } else { said[i - delay] * share } + if i % 2 == 0 { 1e-4 } else { -1e-4 })
                .collect();
            ear.speaker(frame);
            ear.mic(&back, |_| {});
        }
        ear.coupling.apart()
    }

    #[test]
    fn headphones_are_told_from_a_loudspeaker() {
        assert!(apart(0.0, 5));
        assert!(!apart(0.1, 5));
        assert!(!apart(1.0, 5));
    }

    #[test]
    fn a_silent_microphone_is_told_from_a_quiet_room() {
        let dead = |sample: f32| {
            let mut ear = Ear::new(HEAR_RATE, HEAR_RATE);
            let mut all = true;
            ear.mic(&[sample; FRAME * 3], |heard| all &= heard.dead);
            all
        };
        assert!(dead(0.0) && !dead(1e-5));
    }
}
