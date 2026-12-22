# Voice for calling a coding session: the options

Checked 2026-12-21. "Delay" is from the end of the person's speech to the first sound back, without the session model's own thinking time. **M** = measured by us on an M6 Mac mini, **S** = from the linked source, **E** = our estimate.

The person we build for has one way out: AWS, through a company gateway. The session's own model already works there. The question is only where the voice comes from. In every option the session's model keeps doing the thinking and the coding.

| | 1. Fully local | 2. Bedrock speech-to-speech | 3. Mix: Transcribe + Polly |
|---|---|---|---|
| What runs | Silero VAD, Parakeet speech-to-text and Pocket TTS on the CPU | Amazon Nova 2.5 Sonic hears, talks and calls the session as a tool | Amazon turns speech into text and text into speech; our code runs the call |
| Delay | 0.70 s to its first words ("On it."), 1.0 s to the session's own answer (M, medians of 23 recorded turns, on a Mac busy with other work; much slower when it is overloaded) | 1.39 s median for Nova 2 Sonic (S, [report, table 13][nova]); no figure found for 2.5. It waits 1.5 to 2 s of silence before it takes its turn ([S][turn]) | No figure found. E: 0.8 to 1.5 s, two network services in a row |
| Quality | Clear and natural English voice; plain recognition. The call side follows rules, it does not chat | Best conversation: it can chat, rephrase and answer while the session works | Good recognition and good voices; same rules as local |
| Cost per hour of talk | $0 | About $0.80 plus text tokens (E: half the hour spoken by the model, at an [unofficial][tok] 25 tokens a second) | About $1.00 to $1.40 (E: $0.60 Transcribe, plus 27,000 characters of Polly neural or generative) |
| Download | 871 MB, once | Nothing | Nothing |
| What leaves the machine | No audio. The recognised text goes to the session's model, like typed text | All microphone audio while unmuted, and the text of the call, to Bedrock in the chosen region | All microphone audio, and every spoken sentence |
| Company gateway | **Always works**: it adds no network call of its own | **Only some**, see below | **Unlikely**: two other hosts, `transcribestreaming.*` and `polly.*` |

## What Bedrock offers today

| Model | Regions | State |
|---|---|---|
| `amazon.nova-2-5-sonic` | us-east-1, us-west-2, eu-north-1, ap-northeast-1 | Active ([card][c25]) |
| `amazon.nova-2-sonic-v1:0` | the same four | Active, but its earliest end date (2026-12-02) has passed ([card][c2]) |
| `amazon.nova-sonic-v1:0` | | Ended 2026-09-14 |

We found no speech-to-speech model from another vendor on Bedrock. Both live models run only over `InvokeModelWithBidirectionalStream`, one connection lasts at most 8 minutes, and an account gets 20 at once per region.

## What a gateway lets through

A gateway that carries normal Bedrock chat does not automatically carry speech:

- **Bedrock API keys (bearer tokens) are [refused][keys] for this call.** A user who has only a gateway key cannot reach Nova Sonic directly.
- The call needs HTTP/2 in both directions, no buffering, and long timeouts. It is signed with SigV4 over the host name, so a proxy that rewrites the host breaks it.
- LiteLLM does [support it][lite], but as a translation: the client speaks the OpenAI Realtime protocol to the gateway with the gateway's own key.
- For Kong, Envoy AI Gateway and Cloudflare we found no support for the Bedrock speech call.

So the Bedrock option needs two transports: **direct** (AWS profile and region, optional custom endpoint or PrivateLink) and **realtime** (LiteLLM-style gateway with a key).

## Speech models that were considered for local use

| Part | Chosen | Not chosen, and why |
|---|---|---|
| Speech detection | Silero VAD, MIT | TEN VAD: licence has a non-compete clause |
| Speech to text | Parakeet TDT 0.6b v3 int8, CC-BY-4.0, 25 European languages | Whisper: it always works through a padded 30-second window, too slow to repeat every moment for live captions |
| Text to speech | Pocket TTS int8, CC-BY-4.0, starts in about 44 ms on an M4 ([S][bench]) | Kokoro: 749 ms on the same test. Supertonic: 1.57 s, and a licence with use restrictions. Piper: GPL phonemizer |
| Speech to speech | none | Moshi is 5.2 GB and Apple-only; LFM2.5-Audio has a custom licence. Neither can hand work to a coding session well |

Every chosen part is free to use commercially and none pulls in GPL code. Notices are in `docs/voice-call.md`.

OpenCode's server already brokers realtime voice sessions for OpenAI, xAI and Gemini Live. None of those is reachable for an AWS-only user, which is the gap this fills.

## Choice

1. **Local is the default.** It is the only option that works for every AWS-only user, whatever their gateway allows. It needs no account, costs nothing, sends no audio anywhere, and is the fastest we could measure or find a figure for.
2. **Bedrock speech-to-speech is the second provider**, for people whose AWS access allows it and who want a voice that can chat. Both transports are built and tested against a fake server; neither has been run against real AWS yet.
3. **The mix is not built.** It costs more than option 2, adds two services, and fails on the gateways we care about most.

The provider is a small part behind one interface, so another one can be added without touching the call itself.

[nova]: https://cdn.amazon.science/c5/3d/84514a224666b5be6de4b43ef4aa/nova-2-0-technical-report2.pdf
[turn]: https://docs.aws.amazon.com/nova/latest/nova2-userguide/sonic-turn-taking.html
[tok]: https://repost.aws/questions/QUNhHJ1dstS9mzzE6ZyRepjg/how-long-a-sonic-token-is
[c25]: https://docs.aws.amazon.com/bedrock/latest/userguide/model-card-amazon-nova-2-5-sonic.html
[c2]: https://docs.aws.amazon.com/bedrock/latest/userguide/model-card-amazon-nova-2-sonic.html
[keys]: https://docs.aws.amazon.com/bedrock/latest/userguide/api-keys-use.html
[lite]: https://docs.litellm.ai/docs/providers/bedrock_realtime_with_audio
[bench]: https://5uck1ess.github.io/tts-bench/mac-default/speed.html
