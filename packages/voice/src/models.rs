//! The local voice models: where they live, what they are, and fetching them once the user agreed.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::protocol::Local;

/// Small enough to ship with the program, so only the large models are ever downloaded. MIT.
const VAD: &[u8] = include_bytes!("../assets/silero_vad.onnx");

struct File {
    /// Path inside the models folder, and on a mirror.
    name: &'static str,
    /// Pinned to a revision; the hash is checked as well.
    url: &'static str,
    bytes: u64,
    sha256: &'static str,
}

macro_rules! stt {
    ($file:literal) => {
        concat!("https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8/resolve/47ae16ffe8296c615b38407145d645adf5f9e8c0/", $file)
    };
}
macro_rules! tts {
    ($file:literal) => {
        concat!("https://huggingface.co/csukuangfj2/sherpa-onnx-pocket-tts-int8-2026-01-26/resolve/4145e1e8ec6c81dc73a28641c6ab031ab57ea5b3/", $file)
    };
}

const FILES: &[File] = &[
    File { name: "stt/encoder.int8.onnx", url: stt!("encoder.int8.onnx"), bytes: 653_312_901, sha256: "269c3819b33395c9a85b68afa6378d76cb52ccb2f38cb9e657285c23e0a1ebe8" },
    File { name: "stt/decoder.int8.onnx", url: stt!("decoder.int8.onnx"), bytes: 11_845_274, sha256: "0222a86147299d4dee90edf95b6d13827edb42ad8b7c9cf0b2582f030937c0b5" },
    File { name: "stt/joiner.int8.onnx", url: stt!("joiner.int8.onnx"), bytes: 6_355_277, sha256: "cbd02f3696e9944970111fb439d9c3fd365a80374565f13f2b9c7007d253fc98" },
    File { name: "stt/tokens.txt", url: stt!("tokens.txt"), bytes: 93_939, sha256: "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d" },
    File { name: "tts/lm_flow.int8.onnx", url: tts!("lm_flow.int8.onnx"), bytes: 9_962_530, sha256: "8d627d235c44a597da908e1085ebe241cbbe358964c502c5a5063d18851a5529" },
    File { name: "tts/lm_main.int8.onnx", url: tts!("lm_main.int8.onnx"), bytes: 76_341_079, sha256: "bfc0c7e7e3d72864fa3bb2ee499f62f21ddc1474b885f5f3ca570f8be73e787e" },
    File { name: "tts/encoder.onnx", url: tts!("encoder.onnx"), bytes: 72_713_165, sha256: "e8f2f6d301ffb96e398b138a7dc6d3038622d236044636b73d920bab85890260" },
    File { name: "tts/decoder.int8.onnx", url: tts!("decoder.int8.onnx"), bytes: 22_693_618, sha256: "12b0857402d31aead94df19d6783b4350d1f740e811f3a3202c70ad89ae11eea" },
    File { name: "tts/text_conditioner.onnx", url: tts!("text_conditioner.onnx"), bytes: 16_388_343, sha256: "0b84e837d7bfaf2c896627b03e3f080320309f37f4fc7df7698c644f7ba5e6b1" },
    File { name: "tts/vocab.json", url: tts!("vocab.json"), bytes: 69_478, sha256: "6fb646346cf931016f70c4921aab0900ce7a304b893cb02135c74e294abfea01" },
    File { name: "tts/token_scores.json", url: tts!("token_scores.json"), bytes: 123_616, sha256: "5be2f278caf9b9800741f0fd82bff677f4943ec764c356f907213434b622d958" },
    File {
        name: "tts/voice.wav",
        url: "https://huggingface.co/kyutai/tts-voices/resolve/323332d33f997de8394f24a193e1a76df720e01a/voice-zero/caro_davy.wav",
        bytes: 743_528,
        sha256: "40c692c005a0268a7a5b6ebae348077d3dca6a86eb6b12bd36e343bbcd71b5f6",
    },
];

pub struct Models {
    dir: PathBuf,
}

impl Models {
    pub fn at(settings: &Local) -> Self {
        let dir = if settings.models_dir.is_empty() { default_dir() } else { PathBuf::from(&settings.models_dir) };
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path(&self, name: &str) -> String {
        self.dir.join(name).to_string_lossy().into_owned()
    }

    /// What is still to be downloaded. Zero means a local call can start.
    pub fn missing_bytes(&self) -> u64 {
        FILES.iter().filter(|file| !self.has(file)).map(|file| file.bytes).sum()
    }

    /// Files appear under their final name only after the hash was checked, so the size is enough here.
    fn has(&self, file: &File) -> bool {
        std::fs::metadata(self.dir.join(file.name)).is_ok_and(|meta| meta.len() == file.bytes)
    }

    /// The path of the voice activity model, written out from the program when needed.
    pub fn vad(&self) -> Result<String, String> {
        let path = self.dir.join("silero_vad.onnx");
        if !std::fs::metadata(&path).is_ok_and(|meta| meta.len() == VAD.len() as u64) {
            std::fs::create_dir_all(&self.dir).and_then(|()| std::fs::write(&path, VAD)).map_err(|error| format!("could not write {}: {error}", path.display()))?;
        }
        Ok(path.to_string_lossy().into_owned())
    }

    /// Downloads what is missing. `progress` gets the bytes done and in total.
    pub fn download(&self, settings: &Local, mut progress: impl FnMut(u64, u64)) -> Result<(), String> {
        let total = self.missing_bytes();
        let mut done = 0;
        // The proxy settings of the environment apply: a company network may allow nothing else.
        let agent = ureq::Agent::config_builder().tls_config(crate::server::system_trust()).timeout_connect(Some(Duration::from_secs(20))).timeout_per_read(Some(Duration::from_secs(60))).build().new_agent();
        for file in FILES.iter().filter(|file| !self.has(file)) {
            let url = match settings.models_url.trim_end_matches('/') {
                "" => file.url.to_string(),
                mirror => format!("{mirror}/{}", file.name),
            };
            self.fetch(&agent, file, &url, |bytes| {
                done += bytes;
                progress(done, total);
            })?;
        }
        Ok(())
    }

    fn fetch(&self, agent: &ureq::Agent, file: &File, url: &str, mut got: impl FnMut(u64)) -> Result<(), String> {
        let path = self.dir.join(file.name);
        let part = path.with_extension("part");
        let disk = |error: std::io::Error| format!("could not write {}: {error}", part.display());
        std::fs::create_dir_all(path.parent().unwrap_or(&self.dir)).map_err(disk)?;
        let response = agent.get(url).call().map_err(|error| format!("could not download {}: {error}", file.name))?;
        // One byte more than expected is enough to know that it is the wrong file.
        let mut body = response.into_body().into_reader().take(file.bytes + 1);
        let mut out = std::fs::File::create(&part).map_err(disk)?;
        let mut hash = Sha256::new();
        let mut buffer = vec![0; 1 << 17];
        loop {
            let read = body.read(&mut buffer).map_err(|error| format!("the download of {} broke off: {error}", file.name))?;
            if read == 0 {
                break;
            }
            hash.update(&buffer[..read]);
            out.write_all(&buffer[..read]).map_err(disk)?;
            got(read as u64);
        }
        out.sync_all().map_err(disk)?;
        drop(out);
        let sum: String = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
        if sum != file.sha256 {
            let _ = std::fs::remove_file(&part);
            return Err(format!("{} is not the expected file; it was removed", file.name));
        }
        std::fs::rename(&part, &path).map_err(disk)
    }
}

fn default_dir() -> PathBuf {
    let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    if let Some(dir) = var("OPENCODE_VOICE_MODELS") {
        return dir;
    }
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|home| home.join("Library/Application Support"))
    } else {
        var("XDG_DATA_HOME").or_else(|| var("HOME").map(|home| home.join(".local/share")))
    };
    base.unwrap_or_else(std::env::temp_dir).join("opencode").join("voice")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_file_is_refused() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let _ = stream.read(&mut [0; 4096]);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nwrong");
            }
        });
        let dir = std::env::temp_dir().join(format!("opencode-voice-test-{}", std::process::id()));
        let settings = Local { models_dir: dir.to_string_lossy().into_owned(), models_url: format!("http://127.0.0.1:{port}/") };
        let models = Models::at(&settings);
        let missing = models.missing_bytes();
        assert!(missing > 800_000_000);
        let error = models.download(&settings, |_, _| {}).unwrap_err();
        assert!(error.contains("not the expected file"), "{error}");
        assert_eq!(models.missing_bytes(), missing);
        assert!(!dir.join("stt/encoder.int8.part").exists());
        std::fs::metadata(models.vad().unwrap()).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}
