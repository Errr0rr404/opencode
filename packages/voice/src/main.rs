use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use opencode_voice::audio::SAY_RATE;
use opencode_voice::bench;
use opencode_voice::engine::{self, Engine, Handle, Line, Wires};
use opencode_voice::models::Models;
use opencode_voice::protocol::{Bedrock, In, Local, Out, ProviderKind, Server, Settings, Start, Transport, VERSION, Who};
use opencode_voice::provider::local::Speaker;
use opencode_voice::rehearsal::{Beat, Rehearsal, SESSION};
use opencode_voice::trial::{Trial, write_wav};

const USAGE: &str = "\
opencode-voice: the voice side of a call with an OpenCode session

  --stdio [SPEECH...]         talk to the OpenCode desktop app (JSON lines)
  setup                       download the local voice models
  try [SPEECH...]             have a short call and print what happens
  bench [--think MS] FILE...  measure the delay with recorded speech (wav files)
  speak TEXT                  write TEXT as speech to the file given with --save

SPEECH replaces the microphone: a wav file, +FILE to talk over the voice, or wait:SECONDS.

try, with built-in recordings and a scripted session unless told otherwise:
  --microphone                use the microphone and the loudspeaker
  --server URL --session ID   use a real session (OPENCODE_VOICE_AUTH: its Authorization header)
  --bedrock                   use Amazon Nova Sonic through Bedrock instead of the local models
  --region R --profile P      where and as whom; the usual AWS credentials otherwise
  --endpoint URL              a gateway that passes Bedrock's own calls through
  --gateway URL               a gateway with an OpenAI-style realtime API, such as LiteLLM
  --key-env NAME --key-file F where the key for --gateway is
  --model ID --voice NAME     another speech model or voice

Options: --models DIR, --models-url URL, --save FILE (a recording of the call), --echo 0..1,
--as WAV (the voice for speak)";

struct Args(Vec<String>);

impl Args {
    fn flag(&mut self, name: &str) -> bool {
        let at = self.0.iter().position(|arg| arg == name);
        at.map(|at| self.0.remove(at)).is_some()
    }

    fn option(&mut self, name: &str) -> Option<String> {
        let at = self.0.iter().position(|arg| arg == name)?;
        self.0.remove(at);
        (at < self.0.len()).then(|| self.0.remove(at))
    }

    fn set(&mut self, name: &str, value: &mut String) -> bool {
        self.option(name).map(|given| *value = given).is_some()
    }
}

fn main() -> ExitCode {
    let mut args = Args(std::env::args().skip(1).collect());
    let mut local = Local::default();
    args.set("--models", &mut local.models_dir);
    args.set("--models-url", &mut local.models_url);
    let save = args.option("--save").map(PathBuf::from);
    let echo = args.option("--echo").and_then(|echo| echo.parse().ok()).unwrap_or(0.2);
    let command = if args.0.is_empty() { String::new() } else { args.0.remove(0) };
    let result = match command.as_str() {
        "--stdio" => stdio(&args.0, echo, save.as_deref()),
        "setup" => setup(&local),
        "try" => attempt(args, local, echo, save.as_deref()),
        "bench" => {
            let think = args.option("--think").and_then(|ms| ms.parse().ok()).unwrap_or(1500);
            measure(local, &args.0, think, echo)
        }
        "speak" => speak(args, &local, save.as_deref()),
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
fn stdio(speech: &[String], echo: f32, save: Option<&Path>) -> Result<(), String> {
    let trial = if speech.is_empty() { None } else { Some(Trial::new(speech, echo)?) };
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
                match &trial {
                    Some(trial) => call(&start, rx, |wires| trial.open(wires, |note| eprintln!("{note}"), || {})),
                    None => call(&start, rx, engine::devices),
                }
                return match (trial, save) {
                    (Some(trial), Some(path)) => trial.save(path),
                    _ => Ok(()),
                };
            }
            In::Download { local } => match Models::at(&local).download(&local, progress(|done, total| emit(&Out::Download { done, total }))) {
                Ok(()) => emit(&Out::Downloaded),
                Err(message) => emit(&Out::Error { message }),
            },
            In::Hangup => {
                emit(&Out::Ended { reason: "hangup".into() });
                break;
            }
            In::Mute { .. } | In::Repeat | In::Quiet => {}
        }
    }
    Ok(())
}

fn call(start: &Start, commands: mpsc::Receiver<In>, open: impl FnOnce(&Wires) -> Result<Line, String>) {
    let call = Engine::default();
    let handle: Handle = call.handle();
    std::thread::spawn(move || {
        for command in commands {
            handle.command(command);
        }
        handle.command(In::Hangup);
    });
    call.run(start, |report| engine::provider(&start.settings, report), open, |event| emit(&event));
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

fn speak(mut args: Args, local: &Local, save: Option<&Path>) -> Result<(), String> {
    let path = save.ok_or("speak needs --save FILE")?;
    let dir = format!("{}/tts", Models::at(local).dir().display());
    let voice = args.option("--as").unwrap_or_else(|| format!("{dir}/voice.wav"));
    let speaker = Speaker::with_voice(&dir, &voice, 4)?;
    let (tx, rx) = mpsc::channel();
    speaker.speak(&args.0.join(" "), move |samples| tx.send(samples.to_vec()).is_ok());
    let samples: Vec<f32> = rx.try_iter().flatten().collect();
    write_wav(path, &bench::resample(&samples, SAY_RATE)?, 1, opencode_voice::audio::HEAR_RATE)
}

/// The settings of a trial call, from the command line.
fn trial_settings(args: &mut Args, local: Local) -> Settings {
    let mut bedrock = Bedrock::default();
    args.set("--region", &mut bedrock.region);
    args.set("--profile", &mut bedrock.profile);
    args.set("--endpoint", &mut bedrock.endpoint);
    args.set("--model", &mut bedrock.model);
    args.set("--voice", &mut bedrock.voice);
    args.set("--key-env", &mut bedrock.gateway_key_env);
    args.set("--key-file", &mut bedrock.gateway_key_file);
    let gateway = args.set("--gateway", &mut bedrock.gateway_url);
    if gateway {
        bedrock.transport = Transport::Gateway;
    }
    let provider = if args.flag("--bedrock") || gateway { ProviderKind::Bedrock } else { ProviderKind::Local };
    Settings { provider, local, bedrock }
}

fn attempt(mut args: Args, local: Local, echo: f32, save: Option<&Path>) -> Result<(), String> {
    let settings = trial_settings(&mut args, local);
    let microphone = args.flag("--microphone");
    let (server, session) = (args.option("--server"), args.option("--session"));
    if let Some(unknown) = args.0.iter().find(|arg| arg.starts_with("--")) {
        return Err(format!("unknown option {unknown}\n\n{USAGE}"));
    }
    if settings.provider == ProviderKind::Local && Models::at(&settings.local).missing_bytes() > 0 {
        return Err("The local voice models are not here yet. Run `opencode-voice setup` first.".into());
    }
    let trial = Trial::new(&args.0, echo)?;
    let scripted = Rehearsal::start(|_| {
        let mut beats = Beat::tool(400, "bash", serde_json::json!({ "command": "npm test" }), 9000);
        beats.extend(Beat::text("Forty one of the 42 tests pass. The one that fails is the date parser, on the last day of February.", 400, 25));
        Beat::run(beats)
    });
    let real = server.is_some();
    let start = match (server, session) {
        (Some(base), Some(session)) => Start { server: Server { base, auth: std::env::var("OPENCODE_VOICE_AUTH").ok() }, session, settings },
        (None, None) => Start { server: scripted.address(), session: SESSION.into(), settings },
        _ => return Err("--server and --session belong together".into()),
    };

    let begun = Instant::now();
    let line = move |text: String| println!("{:>6.1}s  {text}", begun.elapsed().as_secs_f32());
    let call = Engine::default();
    let handle = call.handle();
    let (mut answered, mut failed) = (false, None);
    let open = |wires: &Wires| {
        if microphone {
            line("speak now; press Ctrl-C to end the call".into());
            return engine::devices(wires);
        }
        trial.open(wires, line, move || handle.command(In::Hangup))
    };
    call.run(&start, |report| engine::provider(&start.settings, report), open, |event| match event {
        Out::Caption { who, text, done: true, .. } => {
            answered |= who == Who::Agent;
            line(format!("{}: {text}", if who == Who::User { "you" } else { "voice" }));
        }
        Out::State { phase, .. } => line(format!("[{phase:?}]")),
        Out::NeedsDecision { waiting: true } => line("[the session waits for a decision on the screen]".into()),
        Out::Notice { text } => line(text),
        Out::Error { message } => failed = Some(message),
        Out::Ended { reason } => line(format!("[ended: {reason}]")),
        _ => {}
    });
    if let (Some(path), false) = (save, microphone) {
        trial.save(path)?;
        println!("\nRecording: {}", path.display());
    }
    if let Some(message) = failed {
        return Err(message);
    }
    if !answered {
        return Err("The voice never said anything.".into());
    }
    if !real {
        let prompts: Vec<_> = scripted.prompts().into_iter().map(|(_, text)| text).collect();
        println!("\nRequests that reached the session: {prompts:?}");
        if prompts.is_empty() {
            return Err("No request reached the session.".into());
        }
    }
    println!("The call works.");
    Ok(())
}

fn measure(local: Local, files: &[String], think: u64, echo: f32) -> Result<(), String> {
    let mut recordings = Vec::new();
    for file in files {
        let path = PathBuf::from(file);
        let samples = bench::read_wav(&path)?;
        recordings.push((path.file_stem().unwrap_or_default().to_string_lossy().into_owned(), bench::trim(&samples).to_vec()));
    }
    let settings = Settings { local, ..Default::default() };
    println!("{:<8} {:>7} {:>7} {:>7} {:>7}  requests", "turn", "hear", "sound", "speak", "added");
    let turns = bench::run(&settings, &recordings, Duration::from_millis(think), echo, |turn| {
        println!("{:<8} {:>7} {:>7} {:>7} {:>7}  {}{} {}", turn.name, turn.hear_ms, turn.first_sound_ms, turn.speak_ms, turn.added_ms(), turn.prompts, if turn.early { " (early)" } else { "" }, turn.heard);
    })?;
    let measured: Vec<_> = turns.iter().filter(|turn| !turn.early).collect();
    let column = |value: fn(&bench::Turn) -> u64| measured.iter().map(|turn| value(turn)).collect::<Vec<_>>();
    let worst = |mut values: Vec<u64>| {
        values.sort_unstable();
        values.get((values.len() * 9).div_ceil(10).saturating_sub(1)).copied().unwrap_or(0)
    };
    println!("\n{} turns measured, of {} recordings ({} left out for noise after the last word); milliseconds", measured.len(), recordings.len(), turns.len() - measured.len());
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
