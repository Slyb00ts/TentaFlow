# Meeting Bot

## Meeting Bot

Core is the iroh CLIENT of the per-meeting `teams-bot` sidecar. `MeetingManager::start_session`
registers a `QuicServiceHandle` (`iroh://<bot_endpoint_id>` + direct addr `127.0.0.1:<quic_port>`)
under `meeting-bot-<session_id>` via `ServiceManager::register_meeting_bot`; the reconnect loop
(`handles_cache::spawn_quic_reconnect_loop`) attaches `services/runtime/reverse_listener.rs`
(`accept_bi` on the connection Core dialled) ONLY when the handle carries a `ReverseWiring` -
set only for engines whose manifest declares `reverse_requests = true` (teams-bot does). Any other
service's `open_bi` is never accepted; per-service concurrency is capped
(`DEFAULT_MAX_REVERSE_STREAMS`), frames by `tentaflow_transport::MAX_FRAME_SIZE`.

The bot never picks models or flows: every speech segment is one `ModelPayload::FlowInvoke`
(`stream=true`) served by `meeting/flow_turn.rs` - session looked up by `meeting_id`, the
`container_name` must equal the caller's service name (a bot cannot drive another meeting),
pipeline (`stt_alias`/`llm_alias`/`tts_alias`/`flow_id`, migration 131, default flow
`MEETING_BOT_FLOW_ID`) read from the session row. Raw PCM is wrapped into WAV for STT, the
meeting context (active speaker, roster, last transcripts) is the trigger's `input_0`, meta
follows the envelope contract (`output_audio`, `model`, `stt_model`, `tts_model`, `format=wav`:
only the WAV header carries the TTS engine's sample rate; Core resamples to the bot's 16 kHz).
Chunk order: `Transcript` (recorded BEFORE the first token), `TextDelta`, `AudioChunk`,
`Done`. The first 32 bytes of text are held back for the `<NO_RESPONSE>` marker - on a hit the
execution is cancelled and nothing (no held audio) reaches the meeting. Only
`SUMMARIZATION_ALIAS` still travels to the bot as env; `RESPOND_ENABLED=false` makes the bot send
`respond=false` and Core returns the transcript only.

Nobody is recognized by voice. The bot names a speaker only from what Teams shows
(`teams-bot/src/speakers.rs`): a contributing source (CSRC) is exact in time and names the speech, a
lit tile only teaches whose that source is. The light comes on late and stays on over the next
speaker's words, so it never names speech by itself, and a call without sources has no names. A
speaker who is not proven is an empty name in Core and `meeting.unknown_speaker` in the UI, never an
id, a guess or the last known name.

A sidecar is NOT a trusted peer. Both reverse entry points take `caller: Option<&ReverseCaller>` -
`None` is mesh forwarding (trust-paired node, unchanged access), `Some` is a container. For a
container the streaming path accepts ONLY `FlowInvoke`, and the unary path accepts only `Audio`,
`Completion`, `PromptFetch`, `MeetingEvent` and `Hearing`, each bound to a meeting the caller owns through
the one gate `meeting/flow_turn.rs::lookup_owned_session` (`container_name == service_name`, not
ended/leaving). Everything else (`Embeddings`, `Vision`, `Rerank`, `CameraCv`, `Documents`, …) is
`Unauthorized` - Core is not an anonymous inference proxy. `Completion`/`PromptFetch` stay open
because the bot's summarizer uses them; that is why the bot puts `meeting_id` into
`ModelRequest.metadata` for both.

A broken reverse stream must stop the work: `run_flow_turn` arms a `DropGuard` on the request's
`CancellationToken` (disarmed only when the stream ended by itself), so aborting the producer task
cancels LLM + TTS instead of running to the 120 s turn deadline. Independently,
`finalize_streaming_flow` cancels when `outbound_tx.send` fails - a dropped consumer never leaves a
flow grinding. Transcripts and answers are personal data: logs on these paths carry lengths,
latencies and ids only, never the text.
