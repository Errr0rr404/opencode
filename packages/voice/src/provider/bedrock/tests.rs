//! The whole provider against stand-ins for Bedrock and for a gateway. No AWS account is involved.
//! The stand-in for Bedrock speaks HTTP/1.1, where the real one uses HTTP/2.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use aws_sdk_bedrockruntime::Client;
use aws_sdk_bedrockruntime::config::{BehaviorVersion, Credentials, Region};
use aws_smithy_eventstream::frame::{read_message_from, write_message_to};
use aws_smithy_types::event_stream::{Header, HeaderValue, Message as Frame};
use tokio_tungstenite::tungstenite;

use super::*;

type Log = Arc<Mutex<Vec<(usize, Value)>>>;
/// Answers one event of the client; the number is that of the connection.
type Script = Arc<dyn Fn(usize, &Value) -> Vec<Value> + Send + Sync>;

struct Fake {
    port: u16,
    log: Log,
    /// Request line and headers of every connection.
    heads: Arc<Mutex<Vec<String>>>,
}

impl Fake {
    fn start(serve: impl Fn(usize, TcpStream, &Fake) + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let fake = Self { port: listener.local_addr().unwrap().port(), log: Log::default(), heads: Arc::default() };
        let (serve, port, log, heads) = (Arc::new(serve), fake.port, fake.log.clone(), fake.heads.clone());
        std::thread::spawn(move || {
            for (number, stream) in listener.incoming().flatten().enumerate() {
                let (serve, fake) = (serve.clone(), Fake { port, log: log.clone(), heads: heads.clone() });
                std::thread::spawn(move || serve(number, stream, &fake));
            }
        });
        fake
    }

    fn bedrock(script: Script) -> Self {
        Self::start(move |number, stream, fake| {
            let mut read = BufReader::new(stream.try_clone().unwrap());
            fake.heads.lock().unwrap().push(head(&mut read));
            let mut write = stream;
            write.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: application/vnd.amazon.eventstream\r\ntransfer-encoding: chunked\r\n\r\n").unwrap();
            let mut body = Vec::new();
            while let Some(chunk) = chunk(&mut read) {
                body.extend(chunk);
                while body.len() >= 4 {
                    let length = u32::from_be_bytes(body[..4].try_into().unwrap()) as usize;
                    if body.len() < length {
                        break;
                    }
                    let frame: Vec<u8> = body.drain(..length).collect();
                    let signed = read_message_from(&mut frame.as_slice()).unwrap();
                    assert!(signed.headers().iter().any(|header| header.name().as_str() == ":chunk-signature"));
                    if signed.payload().is_empty() {
                        continue;
                    }
                    let inner = read_message_from(&mut signed.payload().as_ref()).unwrap();
                    let part: Value = serde_json::from_slice(inner.payload()).unwrap();
                    let event: Value = serde_json::from_slice(&STANDARD.decode(part["bytes"].as_str().unwrap()).unwrap()).unwrap();
                    let answers = script(number, &event);
                    fake.log.lock().unwrap().push((number, event));
                    for answer in answers {
                        let _ = write.write_all(&framed(&answer));
                    }
                }
            }
            let _ = write.write_all(b"0\r\n\r\n");
        })
    }

    fn gateway(script: Script) -> Self {
        Self::start(move |number, stream, fake| {
            let mut socket = tungstenite::accept_hdr(stream, |request: &tungstenite::handshake::server::Request, response| {
                let key = request.headers().get("authorization").map(|value| value.to_str().unwrap()).unwrap_or_default();
                fake.heads.lock().unwrap().push(format!("{} {key}", request.uri()));
                Ok(response)
            })
            .unwrap();
            let _ = socket.send(tungstenite::Message::text(json!({ "type": "session.created" }).to_string()));
            while let Ok(message) = socket.read() {
                let tungstenite::Message::Text(text) = message else { continue };
                let event: Value = serde_json::from_str(&text).unwrap();
                let answers = script(number, &event);
                fake.log.lock().unwrap().push((number, event));
                for answer in answers {
                    let _ = socket.send(tungstenite::Message::text(answer.to_string()));
                }
            }
        })
    }

    fn sent(&self, number: usize) -> Vec<Value> {
        self.log.lock().unwrap().iter().filter(|(at, _)| *at == number).map(|(_, event)| event.clone()).collect()
    }
}

fn head(read: &mut impl BufRead) -> String {
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") && read.read_line(&mut head).unwrap_or(0) > 0 {}
    head
}

fn chunk(read: &mut impl BufRead) -> Option<Vec<u8>> {
    let mut line = String::new();
    read.read_line(&mut line).ok()?;
    let length = usize::from_str_radix(line.trim().split(';').next()?, 16).ok()?;
    let mut data = vec![0; length + 2];
    read.read_exact(&mut data).ok()?;
    data.truncate(length);
    (length > 0).then_some(data)
}

fn framed(event: &Value) -> Vec<u8> {
    let text = |value: &'static str| HeaderValue::String(value.into());
    let frame = Frame::new(json!({ "bytes": STANDARD.encode(event.to_string()) }).to_string().into_bytes())
        .add_header(Header::new(":message-type", text("event")))
        .add_header(Header::new(":event-type", text("chunk")))
        .add_header(Header::new(":content-type", text("application/json")));
    let mut bytes = Vec::new();
    write_message_to(&frame, &mut bytes).unwrap();
    let mut chunk = format!("{:x}\r\n", bytes.len()).into_bytes();
    chunk.extend(bytes);
    chunk.extend(b"\r\n");
    chunk
}

#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<Event>>>);

impl Events {
    fn report(&self) -> Report {
        let events = self.0.clone();
        Arc::new(move |event| events.lock().unwrap().push(event))
    }

    fn wait(&self, what: &str, find: impl Fn(&Event) -> bool) -> Event {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            if let Some(event) = self.0.lock().unwrap().iter().find(|event| find(event)) {
                return event.clone();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no {what} in {:?}", self.0.lock().unwrap());
    }

    fn sounds(&self) -> Vec<u64> {
        self.0.lock().unwrap().iter().filter_map(|event| if let Event::Audio { id, .. } = event { Some(*id) } else { None }).collect()
    }
}

fn direct(fake: &Fake, limits: Limits, events: &Events) -> Conversation {
    let port = fake.port;
    let client = move || {
        let config = aws_sdk_bedrockruntime::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .region(Region::new("us-east-1"))
            .credentials_provider(Credentials::new("id", "secret", None, None, "test"))
            .endpoint_url(format!("http://127.0.0.1:{port}"))
            .build();
        std::future::ready(Client::from_conf(config))
    };
    let way = Way { dial: Box::new(move || direct::dial("amazon.nova-2-5-sonic".into(), client())), dialect: Box::new(|| Box::new(nova::Nova::new("matthew"))) };
    Conversation::start(way, limits, events.report()).unwrap()
}

fn nova(name: &str, body: Value) -> Value {
    json!({ "event": { name: body } })
}

fn words(id: &str, role: &str, stage: &str, text: &str, stop: &str) -> Vec<Value> {
    vec![
        nova("contentStart", json!({ "contentId": id, "type": "TEXT", "role": role, "additionalModelFields": json!({ "generationStage": stage }).to_string() })),
        nova("textOutput", json!({ "contentId": id, "role": role, "content": text })),
        nova("contentEnd", json!({ "contentId": id, "type": "TEXT", "stopReason": stop })),
    ]
}

fn sound(id: &str, stop: &str) -> Vec<Value> {
    vec![
        nova("contentStart", json!({ "contentId": id, "type": "AUDIO", "role": "ASSISTANT" })),
        nova("audioOutput", json!({ "contentId": id, "role": "ASSISTANT", "content": encode(&[0.5; 240]) })),
        nova("contentEnd", json!({ "contentId": id, "type": "AUDIO", "stopReason": stop })),
    ]
}

fn told(event: &Value) -> &str {
    event["event"]["textInput"]["content"].as_str().unwrap_or_default()
}

/// Bedrock as its guide describes it: it answers text and tool results, one after another.
fn sonic() -> Script {
    Arc::new(|_, event| {
        let mut answer = Vec::new();
        if told(event) == "greet" {
            answer.extend(words("a1", "ASSISTANT", "SPECULATIVE", "Hello.", "PARTIAL_TURN"));
            answer.extend(sound("s1", "PARTIAL_TURN"));
            answer.extend(words("a2", "ASSISTANT", "SPECULATIVE", "What can I do?", "PARTIAL_TURN"));
            answer.extend(sound("s2", "END_TURN"));
            answer.extend(words("a3", "ASSISTANT", "FINAL", "Hello.", "END_TURN"));
        } else if told(event) == "ask" {
            answer.extend(words("u1", "USER", "FINAL", "fix the login test", "END_TURN"));
            answer.push(nova("contentStart", json!({ "contentId": "t1", "type": "TOOL", "role": "TOOL" })));
            answer.push(nova("toolUse", json!({ "contentId": "t1", "toolName": "send_to_session", "toolUseId": "use-1", "content": "{\"request\":\"Fix the login test\"}" })));
            answer.push(nova("contentEnd", json!({ "contentId": "t1", "type": "TOOL", "stopReason": "TOOL_USE" })));
        } else if event["event"]["toolResult"].is_object() {
            answer.extend(words("a4", "ASSISTANT", "SPECULATIVE", "I passed it on.", "PARTIAL_TURN"));
            answer.extend(sound("s4", "PARTIAL_TURN"));
            answer.extend(words("a5", "ASSISTANT", "FINAL", "{ \"interrupted\" : true }", "INTERRUPTED"));
        }
        answer
    })
}

#[test]
fn a_call_straight_to_bedrock() {
    let fake = Fake::bedrock(sonic());
    let events = Events::default();
    let mut call = direct(&fake, Limits::default(), &events);
    events.wait("ready", |event| *event == Event::Ready);
    call.notify("greet");
    events.wait("end of the greeting", |event| *event == Event::AudioEnd { id: 1 });
    assert_eq!(events.sounds(), [1, 1], "both sentences are one answer");
    call.hear(&[0.0; 160]);
    call.hear(&[0.0; 400]);
    call.notify("ask");
    events.wait("request", |event| *event == Event::Final("fix the login test".into()));
    events.wait("tool call", |event| *event == Event::ToolCall { id: "use-1".into(), name: "send_to_session".into(), text: "Fix the login test".into() });
    call.tool_result("use-1", "Sent.");
    events.wait("interruption", |event| *event == Event::Interrupted);
    assert_eq!(events.sounds(), [1, 1, 2]);
    assert!(!format!("{:?}", events.0.lock().unwrap()).contains("interrupted\\\""), "the marker is not something that was said");
    drop(call);

    assert!(fake.heads.lock().unwrap()[0].starts_with("POST /model/amazon.nova-2-5-sonic/invoke-with-bidirectional-stream "));
    let sent = fake.sent(0);
    let names: Vec<&str> = sent.iter().map(|event| event["event"].as_object().unwrap().keys().next().unwrap().as_str()).collect();
    assert_eq!(names[..6], ["sessionStart", "promptStart", "contentStart", "textInput", "contentEnd", "contentStart"]);
    assert_eq!(names[names.len() - 3..], ["contentEnd", "promptEnd", "sessionEnd"]);
    let audio = sent.iter().find(|event| event["event"]["audioInput"].is_object()).expect("sound");
    assert_eq!(decode(audio["event"]["audioInput"]["content"].as_str().unwrap()).len(), CHUNK);
    let result = sent.iter().find(|event| event["event"]["toolResult"].is_object()).expect("a result");
    assert_eq!(result["event"]["toolResult"]["content"], "{\"result\":\"Sent.\"}");
}

#[test]
fn a_long_call_moves_to_a_new_connection_and_remembers() {
    let fake = Fake::bedrock(sonic());
    let events = Events::default();
    let mut call = direct(&fake, Limits { calm: Duration::from_millis(300), latest: Duration::from_secs(60) }, &events);
    events.wait("ready", |event| *event == Event::Ready);
    call.notify("greet");
    events.wait("end of the greeting", |event| *event == Event::AudioEnd { id: 1 });
    let start = Instant::now();
    while fake.sent(1).is_empty() && start.elapsed() < Duration::from_secs(10) {
        call.hear(&[0.0; 160]);
        std::thread::sleep(Duration::from_millis(2));
    }
    call.notify("greet");
    events.wait("sound with a new number", |event| matches!(event, Event::Audio { id: 2, .. }));
    let second = fake.sent(1);
    let prompt = second.iter().map(told).find(|text| !text.is_empty()).unwrap();
    assert!(prompt.starts_with(INSTRUCTIONS) && prompt.ends_with("You: Hello. What can I do?"), "{prompt}");
    assert_eq!(events.0.lock().unwrap().iter().filter(|event| **event == Event::Ready).count(), 1);
    assert_eq!(fake.sent(0).last(), Some(&nova("sessionEnd", json!({}))));
}

#[test]
fn a_refused_call_says_why() {
    let fake = Fake::start(|_, mut stream, _| {
        head(&mut BufReader::new(stream.try_clone().unwrap()));
        let body = r#"{"message":"You don't have access to the model with the specified model ID."}"#;
        let _ = write!(stream, "HTTP/1.1 403 Forbidden\r\nx-amzn-errortype: AccessDeniedException\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len());
    });
    let events = Events::default();
    let _call = direct(&fake, Limits::default(), &events);
    let Event::Failed(message) = events.wait("failure", |event| matches!(event, Event::Failed(_))) else { unreachable!() };
    assert!(message.starts_with("Access was refused.") && message.contains("specified model ID"), "{message}");
}

#[test]
fn a_gateway_address_is_taken_in_every_form_people_have() {
    for (given, dialled) in [
        ("https://gateway.example.com", "wss://gateway.example.com/v1/realtime?model=sonic"),
        (" https://gateway.example.com/ ", "wss://gateway.example.com/v1/realtime?model=sonic"),
        ("https://gateway.example.com/v1", "wss://gateway.example.com/v1/realtime?model=sonic"),
        ("wss://gateway.example.com/team/v1/realtime", "wss://gateway.example.com/team/v1/realtime?model=sonic"),
        ("http://127.0.0.1:4000", "ws://127.0.0.1:4000/v1/realtime?model=sonic"),
        ("https://gateway.example.com/v1/realtime?model=other", "wss://gateway.example.com/v1/realtime?model=other"),
        ("https://gateway.example.com/v1?team=a", "wss://gateway.example.com/v1/realtime?team=a&model=sonic"),
    ] {
        assert_eq!(realtime::address(given, "sonic").as_deref(), Ok(dialled));
    }
    assert_eq!(realtime::address("http://localhost", "bedrock/nova:0").unwrap(), "ws://localhost/v1/realtime?model=bedrock%2Fnova%3A0");
    assert!(realtime::address("gateway.example.com", "sonic").is_err());
}

#[test]
fn a_call_through_a_gateway() {
    let script: Script = Arc::new(|_, event| {
        let text = event["item"]["content"][0]["text"].as_str().unwrap_or_default();
        match event["type"].as_str().unwrap() {
            "session.update" => vec![json!({ "type": "session.updated" })],
            "conversation.item.create" if text == "ask" => vec![
                json!({ "type": "conversation.item.input_audio_transcription.delta", "delta": "stop " }),
                json!({ "type": "conversation.item.input_audio_transcription.completed", "transcript": "stop it" }),
                json!({ "type": "response.created", "response": { "id": "r1" } }),
                json!({ "type": "response.text.delta", "delta": "One moment." }),
                json!({ "type": "response.audio.delta", "delta": encode(&[0.5; 240]) }),
                json!({ "type": "response.function_call_arguments.done", "call_id": "c1", "name": "stop_session", "arguments": "{}" }),
                json!({ "type": "input_audio_buffer.speech_started" }),
                json!({ "type": "response.audio.delta", "delta": encode(&[0.5; 240]) }),
                json!({ "type": "response.done" }),
            ],
            _ => Vec::new(),
        }
    });
    let fake = Fake::gateway(script);
    let key = std::env::temp_dir().join(format!("opencode-voice-key-{}", std::process::id()));
    std::fs::write(&key, "not-a-key\n").unwrap();
    let settings = Bedrock { transport: Transport::Gateway, gateway_url: format!("http://127.0.0.1:{}/v1", fake.port), gateway_key_file: key.to_string_lossy().into(), ..Bedrock::default() };
    let events = Events::default();
    let started = start(&settings, events.report());
    std::fs::remove_file(&key).unwrap();
    let mut call = started.unwrap();
    events.wait("ready", |event| *event == Event::Ready);
    call.notify("ask");
    events.wait("tool call", |event| matches!(event, Event::ToolCall { id, name, .. } if id == "c1" && name == "stop_session"));
    call.tool_result("c1", "Stopping.");
    let start = Instant::now();
    while fake.sent(0).len() < 5 && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(events.sounds(), [1], "what comes after the user began to talk is not played");
    let events = events.0.lock().unwrap();
    assert!(events.contains(&Event::Final("stop it".into())));
    assert_eq!(events.iter().filter(|event| **event == Event::Interrupted).count(), 2);
    assert_eq!(fake.heads.lock().unwrap()[0], "/v1/realtime?model=amazon.nova-2-5-sonic Bearer not-a-key");
    let sent = fake.sent(0);
    assert_eq!(sent[0]["session"]["tools"][0]["name"], "send_to_session");
    assert_eq!(sent[3]["item"], json!({ "type": "function_call_output", "call_id": "c1", "output": "{\"result\":\"Stopping.\"}" }));
}
