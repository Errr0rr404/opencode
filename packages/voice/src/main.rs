use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::Duration;

use opencode_voice::engine::{self, Engine, Handle};
use opencode_voice::models::Models;
use opencode_voice::protocol::{In, Local, Out, ProviderKind, Settings, Start, VERSION};
use opencode_voice::bench;

const USAGE: &str = "\
opencode-voice: the voice side of a call with an OpenCode session

  --stdio                     talk to the OpenCode desktop app (JSON lines)
  setup                       download the local voice models
  bench [--think MS] FILE...  measure the delay with recorded speech (wav files)

Options: --models DIR, --models-url URL";

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut option = |name: &str| {
        let at = args.iter().position(|arg| arg == name)?;
        args.remove(at);
        (at < args.len()).then(|| args.remove(at))
    };
    let local = Local { models_dir: option("--models").unwrap_or_default(), models_url: option("--models-url").unwrap_or_default() };
    let think = option("--think").and_then(|ms| ms.parse().ok()).unwrap_or(1500);
    let result = match args.first().map(String::as_str) {
        Some("--stdio") => {
            stdio();
            Ok(())
        }
        Some("setup") => setup(&local),
        Some("bench") => measure(local, &args[1..], think),
        _ => Err(USAGE.to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn emit(event: &Out) {
    let mut out = std::io::stdout().lock();
    let line = serde_json::to_string(event).unwrap_or_default();
    // The app is gone when this fails; stdin ends too, and with it the call.
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

/// One process is one call: it ends with the call, or when the app closes stdin.
fn stdio() {
    emit(&Out::Hello { version: VERSION });
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            match serde_json::from_str::<In>(&line) {
                Ok(command) => drop(tx.send(command)),
                Err(error) => eprintln!("not a command: {error}"),
            }
        }
    });
    while let Ok(command) = rx.recv() {
        match command {
            In::Start(start) => {
                let models = Models::at(&start.settings.local);
                let missing = models.missing_bytes();
                if start.settings.provider == ProviderKind::Local && missing > 0 {
                    emit(&Out::NeedsModels { bytes: missing });
                    continue;
                }
                return call(&start, rx);
            }
            In::Download { local } => match Models::at(&local).download(&local, progress(|done, total| emit(&Out::Download { done, total }))) {
                Ok(()) => emit(&Out::Downloaded),
                Err(message) => emit(&Out::Error { message }),
            },
            In::Hangup => return emit(&Out::Ended { reason: "hangup".into() }),
            In::Mute { .. } | In::Repeat | In::Quiet => {}
        }
    }
}

fn call(start: &Start, commands: mpsc::Receiver<In>) {
    let call = Engine::default();
    let handle: Handle = call.handle();
    std::thread::spawn(move || {
        for command in commands {
            handle.command(command);
        }
        handle.command(In::Hangup);
    });
    call.run(start, |report| engine::provider(&start.settings, report), engine::devices, |event| emit(&event));
}

/// Passes on whole percents only.
fn progress(mut show: impl FnMut(u64, u64)) -> impl FnMut(u64, u64) {
    let mut last = u64::MAX;
    move |done, total| {
        let percent = done * 100 / total.max(1);
        if percent != last {
            last = percent;
            show(done, total);
        }
    }
}

fn setup(local: &Local) -> Result<(), String> {
    let models = Models::at(local);
    println!("Voice models: {}", models.dir().display());
    models.download(local, progress(|done, total| {
        print!("\r{} of {} MB", done / 1_000_000, total / 1_000_000);
        let _ = std::io::stdout().flush();
    }))?;
    println!("\nReady.");
    Ok(())
}

fn measure(local: Local, files: &[String], think: u64) -> Result<(), String> {
    let mut recordings = Vec::new();
    for file in files {
        let path = PathBuf::from(file);
        let samples = bench::read_wav(&path)?;
        recordings.push((path.file_stem().unwrap_or_default().to_string_lossy().into_owned(), bench::trim(&samples).to_vec()));
    }
    let settings = Settings { local, ..Default::default() };
    println!("{:<8} {:>7} {:>7} {:>7} {:>7}  requests", "turn", "hear", "sound", "speak", "added");
    let turns = bench::run(&settings, &recordings, Duration::from_millis(think), 0.2, |turn| {
        println!("{:<8} {:>7} {:>7} {:>7} {:>7}  {} {}", turn.name, turn.hear_ms, turn.first_sound_ms, turn.speak_ms, turn.added_ms(), turn.prompts, turn.heard);
    })?;
    let column = |value: fn(&bench::Turn) -> u64| turns.iter().map(value).collect::<Vec<_>>();
    let worst = |mut values: Vec<u64>| {
        values.sort_unstable();
        values.get((values.len() * 9).div_ceil(10).saturating_sub(1)).copied().unwrap_or(0)
    };
    println!("\n{} turns, of {} recordings; milliseconds", turns.len(), recordings.len());
    for (name, value) in [
        ("end of speech -> request sent", (|turn| turn.hear_ms) as fn(&bench::Turn) -> u64),
        ("end of speech -> first sound", |turn| turn.first_sound_ms),
        ("first text -> its first sound", |turn| turn.speak_ms),
        ("added by the voice layer", bench::Turn::added_ms),
    ] {
        println!("{name:<32} median {:>5}   90% {:>5}", bench::median(column(value)), worst(column(value)));
    }
    println!("recordings taken for more than one request: {}", turns.iter().filter(|turn| turn.prompts > 1).count());
    Ok(())
}
