# Voice calls

Call a coding session from the desktop app and talk it through while it works. The session keeps its own model, whichever provider that comes from, and does all the thinking and coding. The voice is a layer around it, and it can run fully on your computer.

Voice calls are experimental. They are on in the **OpenCode Call** app below, and off by default in any other build.

## Install the Mac app

**OpenCode Call** is this branch as an app for macOS 13 or newer. It installs beside a normal OpenCode and keeps its own settings, sessions and server, so neither one touches the other. Nothing else has to be installed first.

1. Download the `.dmg` file from the [releases of this fork](https://github.com/Errr0rr404/opencode/releases) and open it.
2. Drag **OpenCode Call** onto **Applications**.
3. Open it from Applications. The app is not signed by Apple, so macOS says that it could not verify it. Click **Done**, not "Move to Bin".
4. Open **System Settings → Privacy & Security**, scroll down to the line about OpenCode Call, click **Open Anyway**, and confirm with your password. macOS asks this once for each version you download.
5. Connect your model provider as in any OpenCode, open a session and press the call button.
6. At the first call, press the download button for the voice models (about 870 MB, with a progress bar). Then macOS asks whether OpenCode Call may use the microphone: click **Allow**. If you said no, change it in **System Settings → Privacy & Security → Microphone**. After an update macOS asks again.

To check the download, compare `shasum -a 256 <file>` with the `.sha256` file next to it.

**Bring your provider settings along.** The app starts without them. If your normal OpenCode has its provider (for example Bedrock behind a gateway) in `~/.config/opencode`, open OpenCode Call once, quit it, and copy the file over:

```sh
cp ~/.config/opencode/opencode.json* ~/Library/Application\ Support/rune-opencode.voice/config/
```

A login made inside the normal app is not copied; log in again in OpenCode Call. AWS profiles in `~/.aws` work in both.

Good to know:

- It does not update itself. Install a newer DMG over it.
- It has no "install the command line tool" step, so it cannot replace an `opencode` command you have.
- Secrets that plugins save go into the macOS keychain under the same names as in the normal app.
- Commands that a session runs see `XDG_DATA_HOME`, `XDG_STATE_HOME` and `XDG_CACHE_HOME` pointing into the app's own folder.
- To remove it, delete the app and the folder `~/Library/Application Support/rune-opencode.voice`, which holds the settings, the sessions and the voice models.

## Turn it on

1. In a build other than OpenCode Call, open **Settings → Experimental** and switch on **Voice calls**. A call button appears beside the message box.
2. Open a session, or a new tab, and press the button. In a new tab this creates the session. If the new tab is set to make a worktree first, the button comes after your first message.
3. The first call asks before it downloads the voice models (about 870 MB, once). After that a call starts by itself.
4. Allow the microphone when your system asks.

You need no new account and no key for this.

## During a call

| You | What happens |
|---|---|
| Say what you want | It is passed to the session as a message, and the voice tells you so |
| Ask "how's it going?" | You get an answer at once, also while the session works |
| Say something else while it works | It is passed on too; the session takes it up as it would a typed message |
| Talk over the voice | The voice stops and listens |
| Say "stop" | The voice stops talking. When it is not talking, the session's work is stopped |
| Say "stop the task" or "cancel" | The session's work is stopped |
| Say "say that again" or "go on" | It repeats, or reads the rest |
| Say "mute" or "goodbye" | Mutes the microphone, or hangs up |

The card over the message box shows live captions of both sides, and has buttons for **Mute**, **Stop talking** and **Hang up**. The call goes on while you look at another session or another app.

The voice starts to speak while the model is still writing. Code, commands and logs are only mentioned in a few words; the full text is on the screen.

**Approvals are never given by voice.** When the session wants to run a command that needs your approval, or asks you a question with choices, the voice says so and you answer with the buttons on the screen. Saying "yes" does nothing. The voice program has no code that could answer such a request.

With Amazon Bedrock, the speech model decides what you meant, so the phrases above are not fixed, and you hang up with the button.

## Choose the voice

Settings → Experimental → **Voice**.

### This computer (default)

Speech is recognised and spoken by models that run on your processor. This works behind any gateway, because a call adds no network traffic of its own.

| Setting | For |
|---|---|
| Voice models folder | Another place for the models |
| Voice models address | A copy on your own network, if `huggingface.co` is blocked. It must hold the files under the same names as in the models folder (`stt/…`, `tts/…`). Every file is checked against a fixed SHA-256 |

You can also download the models beforehand with `opencode-voice setup`.

### Amazon Bedrock

Amazon Nova Sonic hears you and talks to you, and passes your requests to the session. It can hold a freer conversation. Your account pays for it: about $0.80 per hour of talk, by our estimate. There are two ways to connect:

**AWS credentials.** For anyone whose AWS access allows `bedrock:InvokeModel` on the speech model.

| Setting | For |
|---|---|
| AWS region | A region with the model: `us-east-1` (default), `us-west-2`, `eu-north-1` or `ap-northeast-1` |
| AWS profile | Empty for the usual credentials |
| Bedrock endpoint | A private endpoint, or a gateway that passes signed Bedrock calls on unchanged, over HTTP/2 |
| Speech model | `amazon.nova-2-5-sonic` by default |

**Realtime gateway.** For anyone who has only a gateway's address and key. The gateway must offer an OpenAI-style realtime API in front of Nova Sonic, as LiteLLM does (1.108.0 or newer, for the tools a call uses).

| Setting | For |
|---|---|
| Gateway address | For example `https://gateway.example.com`; `/v1/realtime` is added when it is missing |
| Where the gateway key is | The path of a file that holds the key, or the name of an environment variable. The key itself is never stored in the settings |
| Speech model | The name the gateway gave the model |

A gateway that carries normal Bedrock chat does not always carry speech, and Bedrock's own API keys are refused for speech. If your gateway does not allow it, use **This computer**: it works with the same session.

### Test it with your own AWS access

This makes one short call with a built-in recording and a scripted session, and prints what happened. It needs no microphone and costs a few cents at most.

```sh
opencode-voice try --bedrock --region us-east-1 --profile NAME
```

Through a realtime gateway, with the key in an environment variable:

```sh
opencode-voice try --bedrock --gateway https://gateway.example.com --key-env NAME
```

Without `--bedrock` the same command tests the voice on this computer.

## What leaves the machine

| | This computer | Amazon Bedrock |
|---|---|---|
| Your voice | Nothing | All sound from the microphone while a call is on and not muted, to Bedrock in your region, or to your gateway |
| What you said, as text | To the session's model, like typed text | The same, and Bedrock has it from the sound |
| What the session answers | Nothing more than without a call | The text the voice should tell you about, and short status lines |
| Other traffic | The one-time download of the models | None |

- No sound is saved on your computer. What you said becomes a normal message in the session.
- During a call, the session's model gets one extra instruction: that its words will be heard, so it should be brief. The instruction is removed when the call ends; the session's history still shows that it was there.
- The voice program talks to the same OpenCode server as the app, with the same login. The app passes that login to it privately, not on its command line.

## Limits

- The voice on this computer speaks English, with one voice. The recogniser knows 25 European languages, but the call's own phrases are English.
- Recognition makes mistakes, mostly with file names and symbols. Read the caption before you trust a request with a name in it.
- The app removes its own voice from the microphone, but headphones are safer than loud speakers.
- It needs about 870 MB of disk.
- The voice adds about one second to the model's own time. We played 28 recorded requests to an M6 Mac mini that was also doing other work, three times, and could measure 23 turns each time. The median was 1.00, 1.27 and 1.01 seconds, and nine in ten turns were under 2.1, 14.7 and 1.1 seconds. The middle run was made while the computer was badly overloaded, so expect long waits then. The first words, such as "On it.", come after about 0.7 seconds.
- One call at a time. Dictation and a call cannot run together.
- Questions and approvals are answered on the screen only.
- Bedrock limits one connection to 8 minutes. The call reconnects by itself and tells the new connection what was said.
- Calls are not available in the browser version.
- Not tested yet: a real call to Bedrock or through a real gateway (both were built against a fake server), a real microphone (calls were tested with recorded speech), and the app on an Intel Mac (that half is built, but it was never run).

## Build it

The voice is a separate program, `opencode-voice`, in `packages/voice`. The desktop app starts it for a call, and looks for it beside its own program file, or where `OPENCODE_VOICE_BIN` points.

```sh
cd packages/voice
cargo build --release
```

To put it into the macOS app, set `OPENCODE_RUNE_VOICE=1` for `packages/desktop/apps/desktop/scripts/build-app.sh`.

To run the app from source with it:

```sh
cd packages/desktop
OPENCODE_VOICE_BIN=../voice/target/release/opencode-voice cargo run -p opencode-desktop
```

To make the DMG (needs Xcode's command line tools, Node, and both Rust targets, `rustup target add aarch64-apple-darwin x86_64-apple-darwin`):

```sh
cd packages/desktop
OPENCODE_CLI_VERSION=0.0.0-dev-1582 CALL_DMG_LABEL=dev-2026-12-22 \
  apps/desktop/scripts/call-dmg.sh ~/call-dmg 2.6.6-dev.20261222
```

The app reports the version (it has to look like one, so the number in front stays), and the file is named after the label.

`OPENCODE_CLI_VERSION` is the OpenCode server that goes into the app, a published version of `@opencode/cli-darwin-arm64`. Take one from about the same day as the upstream commit. The script builds the app for each chip and joins them; with `CALL_DMG_CLEAN=1` it needs about 3 GB of disk at a time.

Useful commands: `opencode-voice try` (a short call without the app), `opencode-voice bench FILE...` (measures the delay with recorded speech), and `cargo test` in `packages/voice`.

Another voice provider is one more implementation of the `Provider` trait in `packages/voice/src/provider.rs`. Why these ones were chosen is in [`packages/voice/OPTIONS.md`](../packages/voice/OPTIONS.md).

## Follow the original project

This branch, `feat/voice-call`, is based on [`1970d8aa23`](https://github.com/anomalyco/opencode/commit/1970d8aa23d2a8c49a097111984905664a1bc880) of `anomalyco/opencode`'s `dev` branch (22 December 2026). To bring it up to date:

1. Fetch and merge. A shallow clone needs its history first (`git fetch --unshallow`).

   ```sh
   git remote add upstream https://github.com/anomalyco/opencode.git
   git remote set-url --push upstream DISABLED
   git fetch upstream dev
   git switch feat/voice-call
   git merge upstream/dev
   ```

2. Fix conflicts. Most of the feature is in folders of its own (`packages/voice`, `packages/desktop/features/voice-call`). Conflicts come where it is wired in: `features/settings/src/pages/mod.rs`, `apps/desktop/src/session/composer/`, `apps/desktop/src/exports.rs`, `apps/desktop/src/workspace/`, `crates/opencode-i18n/locales/rune/en.json`, `scripts/build-app.sh` and `Cargo.lock`. Keep both sides; for `Cargo.lock` take theirs and let Cargo add our lines.
3. Build and test: `cargo test --lib` in `packages/voice`, then `cargo build -p opencode-desktop` and `scripts/guardrails.sh` in `packages/desktop`.
4. Make a call with recorded speech against a real server: `opencode-voice try`, then one call in the app.
5. Change the commit named above, push, and make a new DMG with a higher version.

## Models and licences

| Part | Licence | Comes with |
|---|---|---|
| [Silero VAD](https://github.com/snakers4/silero-vad), hears when you speak | MIT | the program |
| [Parakeet TDT 0.6b v3](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3) by NVIDIA, speech to text ([int8 conversion](https://huggingface.co/csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8)) | CC-BY-4.0 | the download |
| [Pocket TTS](https://huggingface.co/kyutai/pocket-tts) by Kyutai, text to speech ([int8 conversion](https://huggingface.co/csukuangfj2/sherpa-onnx-pocket-tts-int8-2026-01-26)) | CC-BY-4.0 | the download |
| [Voice "caro_davy"](https://huggingface.co/kyutai/tts-voices) from the voice-zero set | CC0 | the download |
| [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx), runs the models | Apache-2.0 | the program |
| [ONNX Runtime](https://github.com/microsoft/onnxruntime) | MIT | the program |

All of them allow commercial use. Pocket TTS asks its users not to imitate a person's voice without consent and not to deceive people with it.
