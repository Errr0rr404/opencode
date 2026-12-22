//! A stand-in for the OpenCode server that plays a script, for tests, the delay measurement and the
//! demo. It serves the same routes and events as the real one, and the timing of the "model" is known.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::protocol::Server;

pub const SESSION: &str = "ses_1";
const AUTH: &str = "Basic cmVoZWFyc2FsOm9ubHk=";

/// One event, some time after the one before it.
#[derive(Debug, Clone)]
pub struct Beat {
    pub after_ms: u64,
    pub kind: String,
    pub data: Value,
}

impl Beat {
    pub fn new(after_ms: u64, kind: &str, mut data: Value) -> Self {
        data["sessionID"] = SESSION.into();
        Self { after_ms, kind: kind.into(), data }
    }

    pub fn tool(after_ms: u64, name: &str, input: Value, takes_ms: u64) -> Vec<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = format!("call_{}", NEXT.fetch_add(1, Ordering::Relaxed));
        vec![
            Self::new(after_ms, "session.tool.input.started", json!({ "id": id, "name": name })),
            Self::new(1, "session.tool.called", json!({ "id": id, "input": input })),
            Self::new(takes_ms, "session.tool.success", json!({ "id": id })),
        ]
    }

    /// One text part, a few characters at a time.
    pub fn text(text: &str, first_ms: u64, each_ms: u64) -> Vec<Self> {
        let chars: Vec<char> = text.chars().collect();
        let mut beats = vec![Self::new(first_ms, "session.text.started", json!({ "ordinal": 0 }))];
        for (i, part) in chars.chunks(4).enumerate() {
            beats.push(Self::new(if i == 0 { 0 } else { each_ms }, "session.text.delta", json!({ "delta": part.iter().collect::<String>() })));
        }
        beats.push(Self::new(0, "session.text.ended", json!({ "text": text })));
        beats
    }

    pub fn run(beats: Vec<Self>) -> Vec<Self> {
        let mut all = vec![Self::new(0, "session.execution.started", json!({}))];
        all.extend(beats);
        all.push(Self::new(0, "session.execution.succeeded", json!({})));
        all
    }

    /// A whole answer without tools.
    pub fn reply(text: &str, first_ms: u64, each_ms: u64) -> Vec<Self> {
        Self::run(Self::text(text, first_ms, each_ms))
    }
}

type Script = dyn Fn(&str) -> Vec<Beat> + Send + Sync;

struct Shared {
    script: Box<Script>,
    streams: Mutex<Vec<TcpStream>>,
    requests: Mutex<Vec<String>>,
    prompts: Mutex<Vec<(Instant, String)>>,
    pending: Mutex<Vec<Value>>,
    /// A helper session that is waiting for a decision: its id and the request.
    helper: Mutex<Option<(String, Value)>>,
    /// Bumped by every prompt and interrupt; a script stops when it is no longer the current one.
    run: AtomicU64,
    working: AtomicU64,
    first_text: Mutex<Vec<Instant>>,
}

#[derive(Clone)]
pub struct Rehearsal {
    port: u16,
    shared: Arc<Shared>,
}

impl Rehearsal {
    pub fn start(script: impl Fn(&str) -> Vec<Beat> + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a local port");
        let port = listener.local_addr().expect("the port").port();
        let shared = Arc::new(Shared {
            script: Box::new(script),
            streams: Mutex::default(),
            requests: Mutex::default(),
            prompts: Mutex::default(),
            pending: Mutex::default(),
            helper: Mutex::default(),
            run: AtomicU64::new(0),
            working: AtomicU64::new(0),
            first_text: Mutex::default(),
        });
        let accept = shared.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let shared = accept.clone();
                std::thread::spawn(move || drop(serve(&shared, stream)));
            }
        });
        Self { port, shared }
    }

    pub fn address(&self) -> Server {
        Server { base: format!("http://127.0.0.1:{}", self.port), auth: Some(AUTH.into()) }
    }

    pub fn requests(&self) -> Vec<String> {
        self.shared.requests.lock().unwrap().clone()
    }

    /// When each prompt arrived and what it said.
    pub fn prompts(&self) -> Vec<(Instant, String)> {
        self.shared.prompts.lock().unwrap().clone()
    }

    /// When the first characters of each answer were sent.
    pub fn first_text(&self) -> Vec<Instant> {
        self.shared.first_text.lock().unwrap().clone()
    }

    pub fn ask(&self, id: &str, action: &str) {
        let request = json!({ "id": id, "sessionID": SESSION, "action": action, "resources": [] });
        self.shared.pending.lock().unwrap().push(request.clone());
        self.shared.emit("permission.asked", &request);
    }

    /// A helper session that already waits for a decision when the call starts.
    pub fn helper_waits(&self, session: &str, id: &str, action: &str) {
        let request = json!({ "id": id, "sessionID": session, "action": action, "resources": [] });
        *self.shared.helper.lock().unwrap() = Some((session.into(), request));
    }

    /// What the button on the screen does.
    pub fn press(&self, id: &str, reply: &str) {
        self.shared.pending.lock().unwrap().retain(|request| request["id"] != id);
        self.shared.emit("permission.replied", &json!({ "sessionID": SESSION, "requestID": id, "reply": reply }));
    }

    pub fn play(&self, beats: Vec<Beat>) {
        play(self.shared.clone(), beats);
    }

    pub fn drop_streams(&self) {
        for stream in self.shared.streams.lock().unwrap().drain(..) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    }
}

impl Shared {
    fn emit(&self, kind: &str, data: &Value) {
        let frame = format!("data: {}\n\n", json!({ "id": "evt_1", "type": kind, "data": data }));
        let chunk = format!("{:x}\r\n{frame}\r\n", frame.len());
        self.streams.lock().unwrap().retain_mut(|stream| stream.write_all(chunk.as_bytes()).is_ok());
    }
}

fn play(shared: Arc<Shared>, beats: Vec<Beat>) {
    let run = shared.run.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        let mut at = Instant::now();
        let mut texts = 0;
        for beat in beats {
            at += Duration::from_millis(beat.after_ms);
            std::thread::sleep(at.saturating_duration_since(Instant::now()));
            if shared.run.load(Ordering::SeqCst) != run {
                return;
            }
            match beat.kind.as_str() {
                "session.execution.started" => shared.working.store(1, Ordering::SeqCst),
                "session.execution.succeeded" => shared.working.store(0, Ordering::SeqCst),
                "session.text.delta" => {
                    if texts == 0 {
                        shared.first_text.lock().unwrap().push(Instant::now());
                    }
                    texts += 1;
                }
                _ => {}
            }
            shared.emit(&beat.kind, &beat.data);
        }
    });
}

fn serve(shared: &Arc<Shared>, stream: TcpStream) -> std::io::Result<()> {
    stream.set_nodelay(true)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut stream = stream;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let mut words = line.split(' ');
        let (method, target) = (words.next().unwrap_or("").to_string(), words.next().unwrap_or("").to_string());
        let (mut length, mut chunked, mut allowed) = (0usize, false, false);
        loop {
            let mut header = String::new();
            reader.read_line(&mut header)?;
            let header = header.trim();
            if header.is_empty() {
                break;
            }
            let (name, value) = header.split_once(':').unwrap_or((header, ""));
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse().unwrap_or(0),
                "transfer-encoding" => chunked = true,
                "authorization" => allowed = value.trim() == AUTH,
                _ => {}
            }
        }
        let body = if chunked { read_chunks(&mut reader)? } else { read_exact(&mut reader, length)? };
        let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let path = target.split('?').next().unwrap_or("").to_string();
        shared.requests.lock().unwrap().push(format!("{method} {path}"));
        if !allowed {
            respond(&mut stream, 401, "{}")?;
            continue;
        }
        if path == "/api/event" {
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n")?;
            let frame = format!("data: {}\n\n", json!({ "id": "evt_0", "type": "server.connected", "data": {} }));
            stream.write_all(format!("{:x}\r\n{frame}\r\n", frame.len()).as_bytes())?;
            shared.streams.lock().unwrap().push(stream);
            return Ok(());
        }
        let own = path.strip_prefix(&format!("/api/session/{SESSION}")).unwrap_or("");
        match (method.as_str(), own) {
            ("POST", "/prompt") => {
                let text = body["text"].as_str().unwrap_or("").to_string();
                shared.prompts.lock().unwrap().push((Instant::now(), text.clone()));
                respond(&mut stream, 200, "{}")?;
                let beats = (shared.script)(&text);
                if !beats.is_empty() {
                    play(shared.clone(), beats);
                }
            }
            ("POST", "/interrupt") => {
                shared.run.fetch_add(1, Ordering::SeqCst);
                let was = shared.working.swap(0, Ordering::SeqCst) == 1;
                respond(&mut stream, 200, &json!({ "interrupted": was }).to_string())?;
                if was {
                    shared.emit("session.execution.interrupted", &json!({ "sessionID": SESSION, "reason": "user" }));
                }
            }
            ("GET", "/permission") => {
                let pending = shared.pending.lock().unwrap().clone();
                respond(&mut stream, 200, &json!({ "data": pending }).to_string())?;
            }
            ("GET", "/form") => respond(&mut stream, 200, r#"{"data":[]}"#)?,
            _ if path == "/api/session/active" => {
                let mut active = if shared.working.load(Ordering::SeqCst) == 1 { json!({ SESSION: { "type": "running" } }) } else { json!({}) };
                if let Some((helper, _)) = &*shared.helper.lock().unwrap() {
                    active[helper] = json!({ "type": "running" });
                }
                respond(&mut stream, 200, &json!({ "data": active }).to_string())?;
            }
            _ if path == "/api/session" => {
                let helper = shared.helper.lock().unwrap().clone();
                let children: Vec<Value> = helper.iter().filter(|_| target.contains(&format!("parentID={SESSION}&"))).map(|(id, _)| json!({ "id": id })).collect();
                respond(&mut stream, 200, &json!({ "data": children }).to_string())?;
            }
            _ if method == "GET" && path.ends_with("/permission") => {
                let helper = shared.helper.lock().unwrap().clone();
                let waiting: Vec<Value> = helper.into_iter().filter(|(id, _)| path.contains(id.as_str())).map(|(_, request)| request).collect();
                respond(&mut stream, 200, &json!({ "data": waiting }).to_string())?;
            }
            _ if path.contains("/instructions/entries/") => respond(&mut stream, 204, "")?,
            _ => respond(&mut stream, 404, "{}")?,
        }
    }
}

fn respond(stream: &mut TcpStream, status: u16, body: &str) -> std::io::Result<()> {
    let length = if status == 204 { String::new() } else { format!("Content-Type: application/json\r\nContent-Length: {}\r\n", body.len()) };
    stream.write_all(format!("HTTP/1.1 {status} X\r\n{length}\r\n{body}").as_bytes())
}

fn read_exact(reader: &mut impl Read, length: usize) -> std::io::Result<Vec<u8>> {
    let mut body = vec![0; length.min(1 << 20)];
    reader.read_exact(&mut body)?;
    Ok(body)
}

fn read_chunks(reader: &mut BufReader<TcpStream>) -> std::io::Result<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let mut size = String::new();
        reader.read_line(&mut size)?;
        let size = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
        let mut chunk = read_exact(reader, size + 2)?;
        chunk.truncate(size);
        if size == 0 {
            return Ok(body);
        }
        body.extend(chunk);
    }
}
