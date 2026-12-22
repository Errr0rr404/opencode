//! A build that lives beside the normal OpenCode and shares nothing with it.
//!
//! `OPENCODE_RUNE_OWN_DATA=<name>` at build time gives the app its own folders
//! (`rune-opencode.<name>`, see [`crate::dirs`]) and gives the server it starts its own state,
//! data, cache, configuration and port. Without it nothing here applies.
//!
//! The server and the libraries in this process find their folders through environment variables,
//! so [`enter`] starts the app over once with them set: changing the environment of a running
//! process is not safe in Rust.

/// The build's own name, `None` in every normal build.
pub const NAME: Option<&str> = option_env!("OPENCODE_RUNE_OWN_DATA");

/// The port of this build's server, away from the one every normal OpenCode service takes
/// (`packages/cli/src/services/service-config.ts`, `defaultPort`).
const PORT: u16 = 48_874;

/// The server's port when this build keeps its own data.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn port() -> Option<u16> {
    NAME.map(|_| PORT)
}

/// The variables that move the server's files into this app's folders; empty in a normal build.
///
/// `XDG_CONFIG_HOME` is left alone: the tools a session runs read it, and `git` or `gh` would look
/// signed out.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn env() -> Vec<(&'static str, String)> {
    if NAME.is_none() {
        return Vec::new();
    }
    let (Some(data), Some(cache)) = (crate::dirs::data(), crate::dirs::cache()) else { return Vec::new() };
    let text = |path: std::path::PathBuf| path.to_string_lossy().into_owned();
    let mut env = vec![
        ("XDG_STATE_HOME", text(data.join("server").join("state"))),
        ("XDG_DATA_HOME", text(data.join("server").join("data"))),
        ("XDG_CACHE_HOME", text(cache.join("server"))),
        ("OPENCODE_CONFIG_DIR", text(data.join("config"))),
        // An update would put the normal OpenCode in this app's place.
        ("OPENCODE_DISABLE_AUTOUPDATE", "1".to_owned()),
    ];
    // The voice program's models, unless whoever starts the app has them elsewhere already.
    if std::env::var_os("OPENCODE_VOICE_MODELS").is_none() {
        env.push(("OPENCODE_VOICE_MODELS", text(data.join("voice"))));
    }
    env
}

/// Starts this process over with [`env`] set, unless it already is. Call before anything reads a
/// folder. The process id and the arguments stay the same.
#[cfg(target_os = "macos")]
pub(crate) fn enter() {
    use std::os::unix::process::CommandExt;

    if NAME.is_none() {
        return;
    }
    let env = env();
    if env.is_empty() {
        eprintln!("opencode-rune: no home folder to keep this app's data in");
        std::process::exit(1);
    }
    if env.iter().all(|(key, value)| std::env::var_os(key).is_some_and(|now| now == value.as_str())) {
        return;
    }
    let failed = match std::env::current_exe() {
        Ok(exe) => std::process::Command::new(exe).args(std::env::args_os().skip(1)).envs(env).exec(),
        Err(err) => err,
    };
    // Going on would read and write the normal OpenCode's files.
    eprintln!("opencode-rune: could not start with this app's own folders: {failed}");
    std::process::exit(1);
}
