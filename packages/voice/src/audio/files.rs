//! A telephone line without hardware: a caller's recorded speech goes in, what the voice says is
//! recorded. It runs in real time and through the same echo removal as a real microphone.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::ear::Ear;
use super::player::Player;
use super::{FRAME, HEAR_RATE};

/// Louder than this counts as sound when delays are measured.
const AUDIBLE: f32 = 0.01;

#[derive(Default)]
struct Line {
    caller: VecDeque<f32>,
    caller_done: Option<Instant>,
    /// Every 10 ms in which the voice was audible.
    audible: Vec<Instant>,
    quiet_frames: u32,
    heard: Vec<f32>,
    said: Vec<f32>,
}

/// The caller's end of the line.
#[derive(Clone)]
pub struct Caller {
    line: Arc<Mutex<Line>>,
    stop: Arc<AtomicBool>,
}

impl Caller {
    /// Connects to `player`. `echo` is how much of the loudspeaker the microphone picks up.
    pub fn connect(player: Player, echo: f32, mut hear: impl FnMut(&[f32]) + Send + 'static) -> Self {
        let line = Arc::new(Mutex::new(Line { quiet_frames: u32::MAX / 2, ..Default::default() }));
        let stop = Arc::new(AtomicBool::new(false));
        let caller = Self { line: line.clone(), stop: stop.clone() };
        std::thread::spawn(move || {
            let mut ear = Ear::new(HEAR_RATE, HEAR_RATE);
            // Sound needs time from the loudspeaker to the microphone.
            let mut air: VecDeque<f32> = VecDeque::from(vec![0.0; FRAME * 4]);
            let mut noise = 1u32;
            let start = Instant::now();
            for tick in 1u32.. {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let mut said = [0.0; FRAME];
                player.pull(&mut said);
                let now = Instant::now();
                let mut mic = [0.0; FRAME];
                {
                    let mut line = line.lock().unwrap();
                    if said.iter().any(|sample| sample.abs() > AUDIBLE) {
                        line.audible.push(now);
                        line.quiet_frames = 0;
                    } else {
                        line.quiet_frames = line.quiet_frames.saturating_add(1);
                    }
                    let had = !line.caller.is_empty();
                    for slot in &mut mic {
                        // A real room is never digitally silent.
                        noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        *slot = line.caller.pop_front().unwrap_or(0.0) + (noise >> 16) as f32 / 65_536.0 * 0.0006 - 0.0003;
                    }
                    if had && line.caller.is_empty() {
                        line.caller_done = Some(now);
                    }
                    line.heard.extend(mic);
                    line.said.extend(said);
                }
                air.extend(said);
                for slot in &mut mic {
                    *slot += air.pop_front().unwrap_or(0.0) * echo;
                }
                ear.speaker(&said);
                ear.mic(&mic, &mut hear);
                std::thread::sleep((start + Duration::from_millis(10) * tick).saturating_duration_since(Instant::now()));
            }
        });
        caller
    }

    /// Speaks into the line. Samples are at `HEAR_RATE`; end them with the last word.
    pub fn say(&self, samples: &[f32]) {
        let mut line = self.line.lock().unwrap();
        line.caller_done = None;
        line.caller.extend(samples);
    }

    /// When the last word of the last `say` was spoken.
    pub fn finished(&self) -> Option<Instant> {
        self.line.lock().unwrap().caller_done
    }

    /// The first moment from `since` on at which the voice could be heard.
    pub fn audible_since(&self, since: Instant) -> Option<Instant> {
        self.line.lock().unwrap().audible.iter().copied().find(|at| *at >= since)
    }

    /// How long the voice has been silent.
    pub fn silent_for(&self) -> Duration {
        Duration::from_millis(10) * self.line.lock().unwrap().quiet_frames.min(1_000_000)
    }

    /// Both sides so far: the caller and the voice, at `HEAR_RATE`.
    pub fn recording(&self) -> (Vec<f32>, Vec<f32>) {
        let line = self.line.lock().unwrap();
        (line.heard.clone(), line.said.clone())
    }

    pub fn hang_up(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
