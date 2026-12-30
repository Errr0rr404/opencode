//! A sound device for rehearsals: a program on this computer plays the room. It gets what the
//! loudspeaker would play and answers with what the microphone would hear, so a whole call can be
//! tried and measured without a sound, and without anybody's microphone.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::ear::{Ear, Heard};
use super::player::Player;

/// Set to the address of the room.
pub const ROOM: &str = "OPENCODE_VOICE_ROOM";
pub const RATE: u32 = 48_000;
/// 10 ms go back and forth at a time, as little-endian `f32`.
const BLOCK: usize = RATE as usize / 100;

/// Dropping it leaves the room.
pub struct Room(Arc<AtomicBool>);

impl Drop for Room {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub fn enter(
    address: &str,
    player: Player,
    mut hear: impl FnMut(Heard) + Send + 'static,
    failed: impl Fn(String) + Send + 'static,
) -> Result<Room, String> {
    let mut stream = TcpStream::connect(address).map_err(|error| format!("The room can't be entered: {error}"))?;
    let _ = stream.set_nodelay(true);
    let left = Arc::new(AtomicBool::new(false));
    let leaving = left.clone();
    std::thread::spawn(move || {
        let mut ear = Ear::new(RATE, RATE);
        let mut next = Instant::now();
        let mut bytes = vec![0; BLOCK * 4];
        while !leaving.load(Ordering::Relaxed) {
            let mut samples = vec![0.0; BLOCK];
            player.pull(&mut samples);
            ear.speaker(&samples);
            for (slot, sample) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(&samples) {
                *slot = sample.to_le_bytes();
            }
            if let Err(error) = stream.write_all(&bytes).and_then(|()| stream.read_exact(&mut bytes)) {
                return failed(format!("The room is gone: {error}"));
            }
            for (sample, slot) in samples.iter_mut().zip(bytes.as_chunks::<4>().0) {
                *sample = f32::from_le_bytes(*slot);
            }
            ear.mic(&samples, &mut hear);
            next += Duration::from_millis(10);
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    });
    Ok(Room(left))
}
