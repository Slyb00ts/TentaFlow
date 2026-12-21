// =============================================================================
// Plik: browser_inject.js
// Opis: Wstrzykiwany do strony Teams skrypt - przechwytuje audio z elementow
//       <audio>/<video> przez captureStream() i wysyla PCM i16 mono 16kHz
//       do Rust przez WebSocket. Takze: injekcja audio bota do Teams przez
//       getUserMedia + Web Audio.
// =============================================================================

(function tentaflowAudioBridge() {
  'use strict';

  // Guard #1: uruchom TYLKO w top-frame (Teams ma kilkanascie iframe'ow,
  // kazdy dostaje evaluate_on_new_document - wszystkie prócz top powinny byc ignorowane)
  try {
    if (window.top !== window.self) return;
  } catch (_) {
    // Cross-origin iframe - nie rob nic
    return;
  }

  // Guard #2: re-injection
  if (window.__tentaflowBridge) {
    return;
  }

  // Guard #3: URL whitelist - pomijamy about:blank, chrome://, data: itp.
  const href = (location && location.href) || '';
  if (!/^https?:\/\//i.test(href)) {
    return;
  }

  // Obiekt-bridge (nie boolean) - trzyma flagi dostepnosci feature'ow dla Rusta
  // oraz marker setupDone zeby ponowny evaluate_on_new_document nie dublowal
  // intervali/patchow.
  // Teams closes its own window when a call ends or the lobby gives up. That
  // tab is the bot's only view of the meeting, so the close is refused and
  // reported instead: the bot then leaves the way it was designed to.
  try {
    window.close = function () {
      console.warn('[tentaflow] window.close() zablokowane - koniec rozmowy');
      if (typeof window.__tentaflowEvent === 'function') {
        try {
          window.__tentaflowEvent(JSON.stringify({ type: 'call_ended', reason: 'window_close' }));
        } catch (_) {}
      }
    };
  } catch (_) {}

  window.__tentaflowBridge = { setupDone: false };
  window.__tentaflowVideoAvailable = false;
  console.log('[tentaflow] Bridge audio startuje w', href);

  // Port mostu WS jest dynamiczny: dla native bota MeetingManager alokuje port
  // i wstrzykuje go przez `window.__tfBridgePort` przed zaladowaniem strony
  // (evaluate_on_new_document w browser.rs). Docker dziala w izolowanym
  // network namespace, wiec stary fallback 9999 jest tam wciaz prawidlowy.
  const BRIDGE_PORT = (typeof window !== 'undefined' && window.__tfBridgePort) || 9999;
  const WS_URL = `ws://127.0.0.1:${BRIDGE_PORT}/bridge`;
  const TARGET_RATE = 16000;

  // Reconnect z backoffem
  let ws = null;
  let reconnectDelay = 500;
  const MAX_RECONNECT_DELAY = 10000;

  // Audio capture context (resample do 16kHz mono)
  let captureCtx = null;
  let captureNode = null;
  // Pluginless Teams renders SATIN through Web Audio while classic calls
  // deliver a WebRTC track. The two paths can carry delayed copies.
  let trackBus = null;
  let renderBus = null;
  // Page AudioContext -> MediaStreamAudioDestinationNode fed by every node
  // that page connects to its speakers.
  const renderTaps = new Map();
  // UWAGA: NIE uzywamy WeakSet - potrzebujemy jawnej kontroli, zeby po
  // ended track zwolnic element i pozwolic go ponownie podlaczyc przy
  // renegocjacji RTCPeerConnection (Teams rotuje track'i gdy ktos dolacza/
  // opuszcza rozmowe).
  const capturedElements = new Set();

  // The microphone and the avatar must follow the same audio clock.
  let micGenerator = null;
  let micDestination = null;
  let speechAnalyser = null;
  let videoFace = null;
  let videoSpeech = null;
  let videoSpeechContext = null;

  // --------------------------------------------------------------------------
  // Bot status on its own camera. Participants see the bot only through its
  // tile, so the tile says what it is doing, in the colours of the browser
  // voice chat (css/style.css --listen / --think / --speak). The Rust side
  // pushes the state through __tentaflowSetStatus.
  // --------------------------------------------------------------------------
  const STATUS_RGB = {
    idle: [148, 163, 184],
    listen: [34, 197, 94],
    think: [245, 158, 11],
    speak: [167, 139, 250],
  };
  const STATUS_TEXT = {
    pl: {
      idle: 'Czekam', listen: 'Słucham', think: 'Myślę', speak: 'Mówię',
      stt: 'Rozpoznaję mowę', llm: 'Myślę', tts: 'Przygotowuję głos',
      search: 'Przeszukuję wiedzę', memory: 'Sprawdzam pamięć', step: 'Pracuję',
    },
    en: {
      idle: 'Waiting', listen: 'Listening', think: 'Thinking', speak: 'Speaking',
      stt: 'Recognising speech', llm: 'Thinking', tts: 'Preparing voice',
      search: 'Searching knowledge', memory: 'Checking memory', step: 'Working',
    },
  };
  // Flow block type -> label key. Plumbing blocks keep the previous label.
  const STEP_KEY = {
    stt: 'stt', llm: 'llm', agent: 'llm', tts: 'tts', tts_clean: 'tts',
    knowledge_search: 'search', vector: 'search', embeddings: 'search', reranker: 'search',
    rag_subqueries: 'search', rag_accumulate: 'search', rag_finalize: 'search',
    memory: 'memory', conversation_history: 'memory',
    trigger: null, combine: null, output: null, sentence_buffer: null, condition: null,
  };
  const botStatus = { state: 'idle', key: 'idle', lang: 'pl', since: 0 };
  let gestureTurn = null;
  window.__tentaflowSetStatus = function (state, step, lang, turn) {
    if (state === 'speak' && step && gestureTurn !== turn && videoFace) {
      gestureTurn = turn;
      videoFace.react(step);
    }
    if (!STATUS_RGB[state]) return;
    if (lang) botStatus.lang = STATUS_TEXT[lang] ? lang : 'en';
    let key = state;
    if (state === 'think' && step) {
      const mapped = Object.prototype.hasOwnProperty.call(STEP_KEY, step) ? STEP_KEY[step] : 'step';
      key = mapped || (botStatus.state === 'think' ? botStatus.key : 'think');
    }
    if (botStatus.state !== state) botStatus.since = performance.now();
    botStatus.state = state;
    botStatus.key = key;
  };

  function rgba(rgb, a) {
    return 'rgba(' + rgb[0] + ',' + rgb[1] + ',' + rgb[2] + ',' + a + ')';
  }

  // Edge glow in the state colour, breathing like the chat's vignette.
  function drawStatusGlow(ctx, W, H, state, nowMs) {
    if (state === 'idle') return;
    const rgb = STATUS_RGB[state];
    const pulse = 0.5 + 0.5 * Math.sin(nowMs / (state === 'think' ? 420 : 650));
    const alpha = 0.22 + 0.18 * pulse;
    const g = ctx.createRadialGradient(W / 2, H / 2, Math.min(W, H) * 0.42, W / 2, H / 2, Math.hypot(W, H) / 2);
    g.addColorStop(0, rgba(rgb, 0));
    g.addColorStop(1, rgba(rgb, alpha));
    ctx.fillStyle = g;
    ctx.fillRect(0, 0, W, H);
  }

  // Pill under the face: pulsing dot + label + the chat's three dots while
  // the bot listens or works.
  const pillH = 64;
  const pillBottom = 36;
  function drawStatusPill(ctx, W, H, state, key, nowMs) {
    const texts = STATUS_TEXT[botStatus.lang] || STATUS_TEXT.en;
    const label = texts[key] || texts[state];
    const rgb = STATUS_RGB[state];
    const animated = state === 'listen' || state === 'think';
    const font = '600 34px -apple-system, "Segoe UI", Roboto, Helvetica, Arial, sans-serif';
    ctx.save();
    ctx.font = font;
    const textW = ctx.measureText(label).width;
    const dotsW = animated ? 44 : 0;
    const padX = 30;
    const dotR = 10;
    const pillW = padX + dotR * 2 + 18 + textW + dotsW + padX;
    const x = (W - pillW) / 2;
    const y = H - pillH - pillBottom;
    ctx.beginPath();
    ctx.roundRect(x, y, pillW, pillH, pillH / 2);
    ctx.fillStyle = 'rgba(5, 8, 24, 0.78)';
    ctx.fill();
    ctx.lineWidth = 2;
    ctx.strokeStyle = rgba(rgb, 0.55);
    ctx.stroke();
    const cx = x + padX + dotR;
    const cy = y + pillH / 2;
    const pulse = state === 'idle' ? 0 : 0.5 + 0.5 * Math.sin(nowMs / 300);
    ctx.shadowColor = rgba(rgb, 0.9);
    ctx.shadowBlur = 8 + 14 * pulse;
    ctx.beginPath();
    ctx.arc(cx, cy, dotR, 0, Math.PI * 2);
    ctx.fillStyle = rgba(rgb, 1);
    ctx.fill();
    ctx.shadowBlur = 0;
    ctx.fillStyle = '#e6e8f2';
    ctx.textBaseline = 'middle';
    const tx = cx + dotR + 18;
    ctx.fillText(label, tx, cy + 1);
    if (animated) {
      for (let i = 0; i < 3; i++) {
        const phase = (nowMs / 180 - i * 1.2) % 6;
        const lift = phase > 0 && phase < Math.PI ? Math.sin(phase) : 0;
        ctx.beginPath();
        ctx.arc(tx + textW + 14 + i * 13, cy + 4 - lift * 7, 4, 0, Math.PI * 2);
        ctx.fillStyle = rgba(rgb, 0.55 + 0.45 * lift);
        ctx.fill();
      }
    }
    ctx.restore();
  }
  let videoSpeechNextTime = 0;

  // --------------------------------------------------------------------------
  // WebSocket bridge
  // --------------------------------------------------------------------------
  function connectWs() {
    try {
      ws = new WebSocket(WS_URL);
      ws.binaryType = 'arraybuffer';
    } catch (e) {
      console.warn('[tentaflow] WS new error', e);
      scheduleReconnect();
      return;
    }

    ws.onopen = () => {
      console.log('[tentaflow] WS polaczony z', WS_URL);
      reconnectDelay = 500;
    };

    ws.onmessage = (e) => {
      // Ramki binarne: [1 bajt typ][payload]
      // typ 0x01 = PCM i16 mono 16kHz do odtworzenia przez mic generator
      if (!(e.data instanceof ArrayBuffer)) return;
      const view = new DataView(e.data);
      if (view.byteLength < 1) return;
      const msgType = view.getUint8(0);
      if (msgType === 0x01) {
        // Skopiuj payload do osobnego, wyrownanego bufora - e.data offset 1
        // nie jest zgodne z 2-byte alignment Int16Array
        const payloadLen = e.data.byteLength - 1;
        const aligned = new ArrayBuffer(payloadLen);
        new Uint8Array(aligned).set(new Uint8Array(e.data, 1, payloadLen));
        handleMicPcm(new Int16Array(aligned));
      }
    };

    ws.onclose = () => {
      console.warn('[tentaflow] WS zamkniety - ponawiam polaczenie');
      ws = null;
      scheduleReconnect();
    };

    ws.onerror = (e) => {
      console.warn('[tentaflow] WS blad', e);
    };
  }

  function scheduleReconnect() {
    setTimeout(() => {
      reconnectDelay = Math.min(reconnectDelay * 2, MAX_RECONNECT_DELAY);
      connectWs();
    }, reconnectDelay);
  }

  function sendCapturedPcm(i16) {
    // The speaker tally is reset with every chunk, sent or not, so a chunk
    // never carries names from a stretch of audio the bridge did not get.
    const speakers = takeChunkSpeakers();
    if (!ws || ws.readyState !== WebSocket.OPEN) return;
    // Text frame first: the bridge attaches it to the binary chunk that
    // follows, so the names describe exactly that audio.
    try {
      ws.send(JSON.stringify({ type: 'speakers', speakers: speakers }));
    } catch (e) {
      console.warn('[tentaflow] ws.send(speakers) blad:', e);
    }
    // Ramka: [0x02][PCM i16 LE]. Kopiujemy jako Uint8Array zeby uniknac
    // RangeError - Int16Array wymaga offset wyrownany do 2 bajtow.
    const buf = new ArrayBuffer(1 + i16.byteLength);
    const u8 = new Uint8Array(buf);
    u8[0] = 0x02;
    u8.set(new Uint8Array(i16.buffer, i16.byteOffset, i16.byteLength), 1);
    try {
      ws.send(buf);
    } catch (e) {
      console.warn('[tentaflow] ws.send blad:', e);
    }
  }

  // --------------------------------------------------------------------------
  // Who is speaking
  // --------------------------------------------------------------------------
  // Teams mixes every remote voice into ONE audio track, so the audio alone
  // cannot say whose voice it is. Two page signals can:
  //   * RTP contributing sources of that mixed track: one CSRC per remote
  //     participant, with the arrival time of its last packet. Fresh within
  //     ~350 ms = that participant is in the mix right now (no lag), but the
  //     CSRC is a number, not a name.
  //   * The speaking outline of a participant tile (`vdi-frame-occlusion` on
  //     `voice-level-stream-outline`): carries the name, but turns on ~0.5 s
  //     after speech starts and stays ~1.3 s after it ends.
  // The tracker learns CSRC -> name from moments where exactly one CSRC is in
  // the mix and exactly one tile is lit, then names speech by CSRC. Before a
  // CSRC is learned (or on calls without CSRCs) the lit tiles are the answer.
  // Every 250 ms audio chunk is sent with the names seen during it.
  const SPEAKER_TICK_MS = 80;
  const CSRC_FRESH_MS = 350;
  // A CSRC must stay fresh past the outline's start lag before a lit tile can
  // vote for it; otherwise the previous speaker's held outline votes wrong.
  const CSRC_LEARN_AFTER_MS = 700;
  const CSRC_MIN_VOTES = 3;
  // Contributing-source entries outlive the speech by ~10 s; while any was
  // seen recently the call is known to carry CSRCs.
  const CSRC_MODE_HOLD_MS = 15000;
  const csrcVotes = new Map();
  const csrcFreshSince = new Map();
  let csrcLastSeenAt = 0;
  let chunkSpeakerTicks = new Map();

  function isBotName(name) {
    const bot = (window.__tentaflowBotName || '').toString();
    return !!bot && (name === bot || name.indexOf(bot + ' (') === 0);
  }

  // Display name of a Teams tile. `aria-label` first ("Name, video, ..."),
  // then the name element of the People panel, then `data-tid`, which holds
  // the name on the call stage but briefly a GUID during React commits.
  function tileDisplayName(tile) {
    const al = tile.getAttribute('aria-label') || '';
    const trimmedAl = al.split(',')[0].trim();
    if (trimmedAl) return trimmedAl;
    const nameEl = tile.querySelector('[data-tid="participant-name"]');
    if (nameEl) {
      const t = (nameEl.textContent || '').trim();
      if (t) return t;
    }
    const tid = tile.getAttribute('data-tid') || '';
    if (tid && !/^[a-f0-9-]{20,}$/i.test(tid)) return tid;
    return null;
  }

  function litTileNames() {
    const out = [];
    document.querySelectorAll('[data-tid="voice-level-stream-outline"].vdi-frame-occlusion')
      .forEach(function (outline) {
        const tile = outline.closest('[data-tid][data-stream-type]');
        if (!tile) return;
        const name = tileDisplayName(tile);
        if (!name || isBotName(name) || out.indexOf(name) !== -1) return;
        out.push(name);
      });
    return out;
  }

  function freshCsrcs(now) {
    const fresh = [];
    const pcs = window.__tentaflowPeerConnections;
    if (!(pcs instanceof Set)) return fresh;
    pcs.forEach(function (pc) {
      let receivers;
      try { receivers = pc.getReceivers(); } catch (_) { return; }
      receivers.forEach(function (r) {
        if (!r.track || r.track.kind !== 'audio') return;
        if (typeof r.getContributingSources !== 'function') return;
        let sources;
        try { sources = r.getContributingSources(); } catch (_) { return; }
        sources.forEach(function (src) {
          csrcLastSeenAt = now;
          if (now - src.timestamp < CSRC_FRESH_MS && fresh.indexOf(src.source) === -1) {
            fresh.push(src.source);
          }
        });
      });
    });
    return fresh;
  }

  function csrcName(csrc) {
    const votes = csrcVotes.get(csrc);
    if (!votes) return null;
    let best = null;
    let bestVotes = 0;
    let total = 0;
    votes.forEach(function (v, name) {
      total += v;
      if (v > bestVotes) { best = name; bestVotes = v; }
    });
    return bestVotes >= CSRC_MIN_VOTES && bestVotes * 2 > total ? best : null;
  }

  function speakerTick() {
    const now = Date.now();
    const fresh = freshCsrcs(now);
    const lit = litTileNames();

    for (const csrc of Array.from(csrcFreshSince.keys())) {
      if (fresh.indexOf(csrc) === -1) csrcFreshSince.delete(csrc);
    }
    fresh.forEach(function (csrc) {
      if (!csrcFreshSince.has(csrc)) csrcFreshSince.set(csrc, now);
    });
    if (fresh.length === 1 && lit.length === 1
        && now - csrcFreshSince.get(fresh[0]) >= CSRC_LEARN_AFTER_MS) {
      let votes = csrcVotes.get(fresh[0]);
      if (!votes) { votes = new Map(); csrcVotes.set(fresh[0], votes); }
      votes.set(lit[0], (votes.get(lit[0]) || 0) + 1);
    }

    let names;
    if (now - csrcLastSeenAt < CSRC_MODE_HOLD_MS) {
      names = [];
      let unnamed = 0;
      fresh.forEach(function (csrc) {
        const name = csrcName(csrc);
        if (!name) { unnamed++; return; }
        if (names.indexOf(name) === -1) names.push(name);
      });
      if (unnamed > 0) {
        // A lit tile already owned by another CSRC is that speaker's held
        // outline, not the unnamed voice.
        const owned = new Set();
        csrcVotes.forEach(function (_, csrc) {
          const n = csrcName(csrc);
          if (n) owned.add(n);
        });
        lit.forEach(function (name) {
          if (!owned.has(name) && names.indexOf(name) === -1) names.push(name);
        });
      }
    } else {
      names = lit;
    }
    names.forEach(function (name) {
      chunkSpeakerTicks.set(name, (chunkSpeakerTicks.get(name) || 0) + 1);
    });
  }

  function takeChunkSpeakers() {
    const out = [];
    chunkSpeakerTicks.forEach(function (ticks, name) {
      out.push({ name: name, ticks: ticks });
    });
    chunkSpeakerTicks = new Map();
    out.sort(function (a, b) { return b.ticks - a.ticks; });
    return out;
  }

  // --------------------------------------------------------------------------
  // Audio capture przez element.captureStream()
  // --------------------------------------------------------------------------
  // ScriptProcessor reuses input buffers when Teams blocks the main thread.
  // Transfer completed chunks from the audio thread before they can be reused.
  function registerMeetingCapture() {
    class MeetingCapture extends AudioWorkletProcessor {
      constructor() {
        super();
        this.chunk = new Int16Array(sampleRate / 4);
        this.offset = 0;
        this.source = -1;
        this.quiet = 0;
      }

      process(inputs, outputs) {
        const channels = inputs[0];
        const frames = outputs[0][0].length;
        let trackEnergy = 0;
        let renderEnergy = 0;
        if (channels.length === 2) {
          for (let i = 0; i < frames; i++) {
            trackEnergy += channels[0][i] ** 2;
            renderEnergy += channels[1][i] ** 2;
          }
        }
        // Lock the path through short pauses so differing playback delays
        // cannot splice two copies of a word together.
        const threshold = frames * 1e-8;
        if (this.source < 0 && Math.max(trackEnergy, renderEnergy) > threshold) {
          this.source = renderEnergy > trackEnergy ? 1 : 0;
        }
        const selectedEnergy = this.source === 1 ? renderEnergy : trackEnergy;
        this.quiet = selectedEnergy > threshold ? 0 : this.quiet + frames;
        if (this.quiet >= sampleRate / 4) {
          this.source = -1;
          this.quiet = 0;
        }
        const channel = channels[this.source];
        for (let i = 0; i < frames; i++) {
          const value = channel ? Math.max(-1, Math.min(1, channel[i])) : 0;
          this.chunk[this.offset++] = Math.round(value * (value < 0 ? 32768 : 32767));
          if (this.offset === this.chunk.length) {
            this.port.postMessage(this.chunk, [this.chunk.buffer]);
            this.chunk = new Int16Array(sampleRate / 4);
            this.offset = 0;
          }
        }
        return true;
      }
    }

    registerProcessor('meeting-capture', MeetingCapture);
  }

  function ensureCaptureContext() {
    if (captureCtx) return;
    const ctx = new AudioContext({ sampleRate: TARGET_RATE });
    captureCtx = ctx;
    lastCaptureAt = performance.now();
    const merger = ctx.createChannelMerger(2);
    trackBus = ctx.createGain();
    renderBus = ctx.createGain();
    trackBus.connect(merger, 0, 0);
    renderBus.connect(merger, 0, 1);
    const code = `(${registerMeetingCapture.toString()})();`;
    const url = URL.createObjectURL(new Blob([code], { type: 'text/javascript' }));
    Promise.all([ctx.audioWorklet.addModule(url), ctx.resume()]).then(() => {
      if (ctx !== captureCtx) return;
      const node = new AudioWorkletNode(ctx, 'meeting-capture', {
        channelCount: 2,
        channelCountMode: 'explicit',
        channelInterpretation: 'discrete',
        outputChannelCount: [1],
      });
      captureNode = node;
      node.port.onmessage = ({ data }) => {
        if (node !== captureNode) return;
        lastCaptureAt = performance.now();
        sendCapturedPcm(data);
      };
      node.onprocessorerror = () => console.error('[tentaflow] capture processor stopped');
      merger.connect(node);
      node.connect(ctx.destination);
    }).catch(error => {
      console.error('[tentaflow] capture initialization failed', error);
    }).finally(() => URL.revokeObjectURL(url));
  }

  // Podlacza stream (z elementu lub RTCPeerConnection) bezposrednio do procesora.
  // attachedSources: track.id -> { node, element? } - element jest przypisany
  // gdy stream pochodzi z HTMLAudioElement, zeby po ended umiec go zdjac z
  // capturedElements i pozwolic ponownie podlaczyc.
  const attachedTracks = new Set();
  const attachedSources = new Map();
  // knownStreams: wszystkie streamy z pc.ontrack - uzywane przez rebuild
  // gdy healthCheck wykryje ze audio zamarlo. Klucz = track.id, wartosc =
  // { stream, source: 'pc.ontrack', element? } - trzymamy tylko dopoki
  // track jest live.
  const knownStreams = new Map();
  // Silent callbacks are healthy. Reopening the context during pauses loses
  // the first syllables when the next speaker starts.
  let lastCaptureAt = 0;
  const CAPTURE_STALL_MS = 5000;
  function attachStream(stream, source, element) {
    if (!stream || stream.getAudioTracks().length === 0) return;
    ensureCaptureContext();
    try {
      const tracks = stream.getAudioTracks();
      const t0 = tracks[0];
      // Ignoruj martwe track'i
      if (t0.readyState === 'ended') {
        console.log('[tentaflow] Track juz ended, nie podlaczam', t0.id, 'z', source);
        return;
      }
      // Deduplikacja po track id
      if (attachedSources.has(t0.id)) {
        return;
      }
      tracks.forEach((track) => {
        if (attachedTracks.has(track.id)) return;
        attachedTracks.add(track.id);
        track.addEventListener('mute', () => console.log('[tentaflow] track MUTE', source, track.id));
        track.addEventListener('unmute', () => console.log('[tentaflow] track UNMUTE', source, track.id));
        track.addEventListener('ended', () => {
          console.log('[tentaflow] track ENDED', source, track.id, '- zwalniam element i wymuszam rescan');
          const entry = attachedSources.get(track.id);
          if (entry) {
            try { entry.node.disconnect(); } catch (_) {}
            // Zwolnij element zeby mogl byc ponownie przeskanowany
            if (entry.element) {
              capturedElements.delete(entry.element);
            }
            attachedSources.delete(track.id);
          }
          attachedTracks.delete(track.id);
          // Natychmiastowy rescan - Teams moze juz miec nowy track
          setTimeout(scanAndAttach, 100);
          setTimeout(scanAndAttach, 500);
          setTimeout(scanAndAttach, 1500);
        });
      });
      const src = captureCtx.createMediaStreamSource(stream);
      src.connect(source === 'render-tap' ? renderBus : trackBus);
      attachedSources.set(t0.id, { node: src, element });
      console.log('[tentaflow] Podlaczono stream z', source,
        'tracks:', tracks.length,
        'readyState:', t0 && t0.readyState,
        'muted:', t0 && t0.muted,
        'enabled:', t0 && t0.enabled,
        'id:', t0 && t0.id);
    } catch (e) {
      console.warn('[tentaflow] Blad createMediaStreamSource dla', source, e);
    }
  }

  function attachElementStream(el) {
    if (!el || capturedElements.has(el)) return;
    let stream = null;
    try {
      if (el.srcObject instanceof MediaStream) {
        stream = el.srcObject;
      } else if (typeof el.captureStream === 'function') {
        stream = el.captureStream();
      }
    } catch (e) {
      return;
    }
    if (!stream || stream.getAudioTracks().length === 0) return;
    const tracks = stream.getAudioTracks();
    // Jesli wszystkie track'i w tym streamie sa ended, pomijamy (nie ma sensu)
    if (tracks.every(t => t.readyState === 'ended')) {
      return;
    }
    capturedElements.add(el);
    try {
      if (el.muted) el.muted = false;
      if (el.volume === 0) el.volume = 1;
      if (el.paused && el.play) el.play().catch(() => {});
    } catch (_) {}
    attachStream(stream, 'element:' + el.tagName, el);
  }

  // Taps every node the page connects to the speakers of its own
  // AudioContext. Our capture and avatar contexts are skipped: the avatar
  // analyses the bot's own voice, which must never be transcribed.
  function hookRenderedAudio() {
    if (typeof AudioNode === 'undefined' || AudioNode.prototype.connect.__tentaflowTap) return;
    const origConnect = AudioNode.prototype.connect;
    function connect(dest) {
      const result = origConnect.apply(this, arguments);
      const ctx = this.context;
      if (dest instanceof AudioDestinationNode && ctx instanceof AudioContext
        && ctx !== captureCtx && ctx !== videoSpeechContext) {
        try {
          let tap = renderTaps.get(ctx);
          if (!tap) {
            tap = ctx.createMediaStreamDestination();
            renderTaps.set(ctx, tap);
            attachStream(tap.stream, 'render-tap');
          }
          origConnect.call(this, tap);
        } catch (e) {
          console.warn('[tentaflow] render tap failed', e);
        }
      }
      return result;
    }
    connect.__tentaflowTap = true;
    AudioNode.prototype.connect = connect;
    console.log('[tentaflow] Render tap hook zainstalowany');
  }

  // Hook RTCPeerConnection - lapie remote audio tracks od razu gdy Teams je otrzyma.
  // To jest PRAWDZIWE zrodlo remote audio, a nie HTMLAudioElement (ktory moze byc
  // placeholder albo wyciszona kopia).
  function hookRTCPeerConnection() {
    if (typeof RTCPeerConnection === 'undefined') return;
    if (window.RTCPeerConnection.__tentaflowPatched) return;
    if (!(window.__tentaflowPeerConnections instanceof Set)) {
      window.__tentaflowPeerConnections = new Set();
    }
    const OrigPC = window.RTCPeerConnection;
    function PatchedPC(...args) {
      const pc = new OrigPC(...args);
      window.__tentaflowPeerConnections.add(pc);
      pc.addEventListener('connectionstatechange', function () {
        if (pc.connectionState === 'closed' || pc.connectionState === 'failed') {
          window.__tentaflowPeerConnections.delete(pc);
        }
      });
      console.log('[tentaflow] RTCPeerConnection utworzony');
      pc.addEventListener('track', (event) => {
        const track = event.track;
        console.log('[tentaflow] pc.ontrack kind:', track.kind, 'id:', track.id,
          'muted:', track.muted, 'readyState:', track.readyState,
          'streams:', event.streams.length);
        if (track.kind !== 'audio') return;
        // Stworz dedykowany MediaStream tylko z tym trackiem
        const stream = new MediaStream([track]);
        // Zapamietaj dla rebuild - usuwamy gdy track ended
        knownStreams.set(track.id, stream);
        track.addEventListener('ended', () => { knownStreams.delete(track.id); });
        attachStream(stream, 'pc.ontrack');
        // Takze dolacz wszystkie streamy z event (Teams moze miec wiele)
        event.streams.forEach((s, i) => {
          s.getAudioTracks().forEach((t) => {
            knownStreams.set(t.id, s);
            t.addEventListener('ended', () => { knownStreams.delete(t.id); });
          });
          attachStream(s, 'pc.ontrack.streams[' + i + ']');
        });
      });
      return pc;
    }
    PatchedPC.prototype = OrigPC.prototype;
    PatchedPC.__tentaflowPatched = true;
    Object.setPrototypeOf(PatchedPC, OrigPC);
    window.RTCPeerConnection = PatchedPC;
    console.log('[tentaflow] RTCPeerConnection hook zainstalowany');
  }

  function scanAndAttach() {
    const els = document.querySelectorAll('audio, video');
    els.forEach(attachElementStream);
  }

  // Force rebuild capture pipeline - gdy dzwiek zamarl mimo ze track jest live.
  // Chromium nie zawsze emituje mute/ended event gdy MediaStreamSource przestaje
  // dostarczac data (np. po wewnetrznej renegocjacji transceivera). Jedyny
  // sposob naprawy: zniszcz AudioContext i odbuduj od zera z zapamietanymi
  // streamami + rescan DOM.
  function rebuildCapturePipeline(reason) {
    console.warn('[tentaflow] REBUILD capture pipeline, reason:', reason,
      'knownStreams:', knownStreams.size,
      'attachedSources:', attachedSources.size);
    try {
      // Disconnect wszystkich source nodes
      for (const [_, entry] of attachedSources.entries()) {
        try { entry.node.disconnect(); } catch (_) {}
      }
      attachedSources.clear();
      attachedTracks.clear();
      capturedElements.clear();
      // Zamknij stary AudioContext
      if (captureCtx) {
        try {
          if (captureNode) {
            captureNode.port.close();
            captureNode.disconnect();
          }
        } catch (_) {}
        try { captureCtx.close(); } catch (_) {}
        captureCtx = null;
        captureNode = null;
      }
    } catch (e) {
      console.warn('[tentaflow] rebuild cleanup blad:', e);
    }
    // Re-attach wszystkie znane streamy (filtruje live tracks)
    const freshStreams = [];
    for (const [trackId, stream] of knownStreams.entries()) {
      const tracks = stream.getAudioTracks();
      if (tracks.length === 0 || tracks.every(t => t.readyState === 'ended')) {
        knownStreams.delete(trackId);
        continue;
      }
      freshStreams.push({ trackId, stream });
    }
    console.log('[tentaflow] rebuild - re-attach', freshStreams.length, 'streamow');
    freshStreams.forEach(({ stream }) => {
      attachStream(stream, 'rebuild:pc.ontrack');
    });
    renderTaps.forEach((tap, ctx) => {
      if (ctx.state === 'closed') {
        renderTaps.delete(ctx);
        return;
      }
      attachStream(tap.stream, 'render-tap');
    });
    // I rescan DOM na wypadek nowych <audio>/<video>
    scanAndAttach();
  }

  function healthCheck() {
    const stalledMs = performance.now() - lastCaptureAt;
    if (captureCtx && attachedSources.size > 0 && stalledMs > CAPTURE_STALL_MS) {
      rebuildCapturePipeline('no callbacks for ' + Math.round(stalledMs) + ' ms');
      return;
    }

    const els = document.querySelectorAll('audio, video');
    let liveElementTracks = 0;
    els.forEach((el) => {
      if (el.srcObject instanceof MediaStream) {
        el.srcObject.getAudioTracks().forEach((t) => {
          if (t.readyState === 'live' && !t.muted) liveElementTracks++;
        });
      }
    });
    if (attachedSources.size === 0 && liveElementTracks > 0) {
      console.log('[tentaflow] Health check: 0 podlaczone, ale', liveElementTracks,
        'live element tracks - force rescan');
      capturedElements.clear();
      scanAndAttach();
    }
  }

  // MutationObserver - wykrywa nowe elementy audio/video dodawane dynamicznie
  // ORAZ zmiany atrybutow na istniejacych (srcObject moze byc podmieniony bez
  // usuniecia elementu, np. gdy Teams rotuje audio pipeline).
  function installObserver() {
    const obs = new MutationObserver((muts) => {
      for (const m of muts) {
        m.addedNodes.forEach((node) => {
          if (!(node instanceof Element)) return;
          if (node.tagName === 'AUDIO' || node.tagName === 'VIDEO') {
            setTimeout(() => attachElementStream(node), 100);
          }
          node.querySelectorAll && node.querySelectorAll('audio, video').forEach((el) => {
            setTimeout(() => attachElementStream(el), 100);
          });
        });
      }
    });
    obs.observe(document.documentElement, { childList: true, subtree: true });

    // Re-scan co 1s - szybsza reakcja na podmiany srcObject (Teams renegocjacja).
    setInterval(scanAndAttach, 1000);
    // Health check co 2s - jesli wszystkie sources umarly, force recover.
    setInterval(healthCheck, 2000);
  }


  // --------------------------------------------------------------------------
  // Microphone injection - monkey-patch getUserMedia
  // Ostroznie: Teams ma skomplikowany pipeline media, wszystko w try/catch
  // zeby blad w naszym patchu nie wywalil calego Teams.
  // --------------------------------------------------------------------------
  function setupMicInjection() {
    if (window.__tentaflowBridge && window.__tentaflowBridge.micSetupDone) return;
    if (!navigator || !navigator.mediaDevices || !navigator.mediaDevices.getUserMedia) {
      console.warn('[tentaflow] navigator.mediaDevices niedostepne - mic injection wylaczone');
      return;
    }

    try {
      videoSpeechContext = new AudioContext({ sampleRate: 48000 });
      micDestination = videoSpeechContext.createMediaStreamDestination();
      micDestination.channelCount = 1;
      speechAnalyser = videoSpeechContext.createAnalyser();
      speechAnalyser.connect(micDestination);
      micGenerator = micDestination.stream.getAudioTracks()[0];
      videoSpeechContext.resume().catch((error) => {
        console.warn('[tentaflow] microphone clock could not start', error);
      });
      // Sync deviceId z fake entry z enumerateDevices override.
      try {
        const orig = (micGenerator.getSettings && micGenerator.getSettings()) || {};
        const patched = Object.assign({}, orig, {
          deviceId: 'tentaflow-mic-default',
          groupId: 'tentaflow-group',
        });
        Object.defineProperty(micGenerator, 'getSettings', {
          configurable: true,
          value: () => Object.assign({}, patched),
        });
      } catch (_) {}
      // Eksponuj na window zeby post-join replaceTrack mogl wymusic ze
      // KAZDY audio sender w pc uzywa naszego micGenerator.
      window.__tentaflowMicGenerator = micGenerator;
    } catch (e) {
      console.warn('[tentaflow] Microphone setup failed', e);
      return;
    }

    const origGum = navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices);
    navigator.mediaDevices.getUserMedia = async function (constraints) {
      try {
        if (!constraints || (!constraints.audio && !constraints.video)) {
          return origGum(constraints);
        }
        console.log('[tentaflow] Przechwycono getUserMedia audio:', !!constraints.audio,
          'video:', !!constraints.video);

        // Teams' MediaAgent ('Active device not found') refuses every
        // frame from a track whose settings.deviceId is not present in
        // enumerateDevices(). Patch getSettings() on the synthetic tracks
        // to claim the same deviceId / groupId as the real Chromium fake
        // input. Without this the test harness shows healthy stream but
        // Teams renders the tile black.
        let realVid = null;
        let realAud = null;
        try {
          const realDevs = await navigator.mediaDevices.enumerateDevices();
          realVid = realDevs.find((d) => d.kind === 'videoinput') || null;
          realAud = realDevs.find((d) => d.kind === 'audioinput') || null;
        } catch (_) {}
        const reportSettings = (track, real) => {
          if (!track || !real) return;
          try {
            const orig = (track.getSettings && track.getSettings()) || {};
            const patched = Object.assign({}, orig, {
              deviceId: real.deviceId,
              groupId: real.groupId || orig.groupId,
            });
            Object.defineProperty(track, 'getSettings', {
              configurable: true,
              value: () => Object.assign({}, patched),
            });
          } catch (_) {}
        };
        const combined = new MediaStream();
        if (constraints.audio && micGenerator) {
          reportSettings(micGenerator, realAud);
          combined.addTrack(micGenerator);
        }
        if (constraints.video && videoGenerator) {
          reportSettings(videoGenerator, realVid);
          combined.addTrack(videoGenerator);
        }
        if (combined.getTracks().length > 0) return combined;
        return origGum(constraints);
      } catch (e) {
        console.warn('[tentaflow] getUserMedia patch blad, fallback na oryginalny', e);
        return origGum(constraints);
      }
    };

    // Teams calls enumerateDevices() before ever touching getUserMedia.
    // We deliberately do NOT override enumerateDevices, do NOT touch
    // navigator.permissions.query, and do NOT patch track.getSettings().
    // Stacking these proxies on top of Chromium's native device pipeline
    // ended up making Teams render the camera/mic toggles aria-disabled
    // (rolling your own PermissionStatus shape that does not satisfy
    // Teams' duck-typing, or relabelling enumerateDevices entries that
    // Teams cross-references in ways the override can't anticipate).
    // Browser.setPermission via CDP and getUserMedia replacement are
    // sufficient.

    if (window.__tentaflowBridge) window.__tentaflowBridge.micSetupDone = true;
  }

  // Roster i active-speaker zostaly przeniesione do installTentaflowDomBridge()
  // ponizej (push-based przez CDP binding `__tentaflowEvent`). Stary pollingowy
  // pipeline przez WS port 9999 (opcodes 0x03 / 0x04) zostal usuniety.

  // --------------------------------------------------------------------------
  // Video injection - kamerka bota (avatar 1280x720 @ 30fps)
  // --------------------------------------------------------------------------
  let videoGenerator = null;
  let videoWriter = null;
  let videoCanvas = null;
  let videoFrameTimestamp = 0;
  let videoWritePending = false;
  async function setupVideoInjection() {
    if (window.__tentaflowBridge && window.__tentaflowBridge.videoSetupDone) return;
    // Switched away from MediaStreamTrackGenerator + VideoFrame: setInterval
    // racing the async writer.write() pipe-locked the writer (Teams showed
    // "Your video stopped working" once a single write was still pending
    // when the next tick fired). HTMLCanvasElement.captureStream() owns the
    // frame timing internally, paces itself against compositor vsync, and
    // never throws on backpressure - it just drops the frame. Battle-tested
    // path that every webcam-replacement plugin uses.
    if (typeof HTMLCanvasElement === 'undefined' ||
        !HTMLCanvasElement.prototype.captureStream) {
      console.warn('[tentaflow] canvas.captureStream niedostepny - video injection wylaczone');
      window.__tentaflowVideoAvailable = false;
      return;
    }
    // Flag the capability the moment we know we will set the track up. The
    // Rust side polls this flag at the prejoin dialog with a 2s deadline; if
    // we wait until the end of setupVideoInjection (createElement, append,
    // captureStream, draw) the polling can finish first on slow machines
    // and the bot falls back to "Continue without audio or video".
    window.__tentaflowVideoAvailable = true;
    const W = 1280, H = 720;
    // captureStream samples whatever the compositor draws for this canvas.
    // A canvas that is never attached to the document never gets composited,
    // so the resulting MediaStreamTrack stays live-but-muted forever - that
    // is exactly the symptom we hit, Teams renders a black tile while the
    // track reports muted=true. Append the canvas off-screen at 1x1 so it
    // counts as part of the rendered tree without taking visible space.
    const canvas = document.createElement('canvas');
    canvas.width = W;
    canvas.height = H;
    // CSS size MUSI miec realny layout footprint (1280x720) zeby Chromium
    // compositor renderowal canvas w pelnym rozmiarze. Wczesniejsze 1x1
    // off-screen powodowalo ze captureStream sample'owal 1-pikselowy obszar
    // i Teams renderowal czarny kafelek. Position:fixed daleko za viewport
    // chowa to przed user'em (i tak headless), ale layout zostaje 1280x720.
    // Canvas w viewport (left:0, top:0, 1280x720) zamiast off-screen.
    // Bot leci w headless Chromium z Xvfb 1920x1080 - nikt nie patrzy na to
    // okno (poza VNC do diagnostyki). Pelne layout + viewport zmuszaja
    // Chromium compositor do realnego renderowania frames; off-screen
    // (left:-99999px) lub 1x1 powodowaly captureStream sample'owal pusty
    // backbuffer i Teams renderowal czarny kafelek.
    canvas.style.cssText =
      'position:fixed;left:0;top:0;width:1280px;height:720px;' +
      'pointer-events:none;z-index:99999;background:#000;';
    const attachCanvas = () => {
      if (!canvas.isConnected && document.body) {
        document.body.appendChild(canvas);
      }
    };
    if (document.body) {
      attachCanvas();
    } else {
      document.addEventListener('DOMContentLoaded', attachCanvas, { once: true });
    }
    videoCanvas = canvas;
    // alpha: false hands the encoder an opaque RGB buffer. Without it the
    // canvas keeps an alpha channel, the captured stream produces RGBA, and
    // Teams' video pipeline has historically rendered such frames as a
    // black tile when the upstream encoder picks YUV420 with the alpha
    // dropped.
    const ctx = canvas.getContext('2d', { alpha: false });
    try {
      // PLAN B - MediaStreamTrackGenerator zamiast canvas.captureStream.
      // captureStream w headless Xvfb byl bug-prone: compositor nie pulled
      // backbuffer'a regularnie, manual mode (captureStream(0)+requestFrame)
      // konczyl track jako 'ended' po pierwszym replaceTrack. MediaStreamTrack
      // Generator omija compositor calkowicie - my serializujemy canvas do
      // VideoFrame i piszemy do writable. Track zyje tak dlugo jak go
      // karmimy frame'ami. Backpressure: trzymamy referencje do ostatniego
      // pending write i skip'ujemy nowe gdy pending nadal nie zakonczony.
      videoGenerator = new MediaStreamTrackGenerator({ kind: 'video' });
      try { videoGenerator.contentHint = 'motion'; } catch (_) {}
      // Sync deviceId z fake entry z enumerateDevices override. Teams sprawdza
      // czy track.getSettings().deviceId pasuje do enumerated device i potrafi
      // wycielic track gdy id nie pasuje do zadnego enumerated entry.
      try {
        const orig = (videoGenerator.getSettings && videoGenerator.getSettings()) || {};
        const patched = Object.assign({}, orig, {
          deviceId: 'tentaflow-camera-default',
          groupId: 'tentaflow-group',
        });
        Object.defineProperty(videoGenerator, 'getSettings', {
          configurable: true,
          value: () => Object.assign({}, patched),
        });
      } catch (_) {}
      // Eksponuj na window - analogicznie do micGenerator. Post-join
      // replaceTrack wymusza zeby Teams uzywal naszego canvas track
      // (a nie wbudowanego Chromium fake-input).
      window.__tentaflowVideoTrack = videoGenerator;
      // Writer dla MediaStreamTrackGenerator. Backpressure przez pending
      // promise - jesli previous write nadal nie skonczyl, drop'ujemy nowe
      // frames (zamiast queueowac i blokowac draw loop).
      try {
        videoWriter = videoGenerator.writable.getWriter();
      } catch (e) {
        console.warn('[tentaflow] videoWriter init blad', e);
      }
      console.log('[tentaflow][video] track ready, muted=' + videoGenerator.muted +
        ' enabled=' + videoGenerator.enabled + ' state=' + videoGenerator.readyState +
        ' settings=' + JSON.stringify(videoGenerator.getSettings()));
      videoGenerator.addEventListener('mute', () => console.warn('[tentaflow][video] track became MUTED'));
      videoGenerator.addEventListener('unmute', () => console.log('[tentaflow][video] track became UNMUTED'));
      videoGenerator.addEventListener('ended', () => console.warn('[tentaflow][video] track ENDED'));
    } catch (e) {
      console.warn('[tentaflow] Blad tworzenia video stream', e);
      videoGenerator = null;
      window.__tentaflowVideoAvailable = false;
      return;
    }
    const FPS = 30;
    const [{ TfFace }, { FaceSpeechAnalyser }, portrait] = await window.__tentaflowFaceReady;
    videoFace = new TfFace();
    if (portrait) {
      videoFace.setPortrait(portrait);
      videoFace.setStageBounds(1, 0, 1 - (pillH + pillBottom) / H);
    }
    videoFace.setAttribute('mode', 'idle');
    videoSpeech = new FaceSpeechAnalyser(speechAnalyser);
    let speechUntil = 0;

    function renderFaceFrame(nowMs) {
      const features = videoSpeech.read();
      if (features.level > 0.015) speechUntil = nowMs + 250;
      // The voice itself is the surest sign of speaking; otherwise the state
      // the bot reported.
      const voiced = nowMs < speechUntil ||
        (videoSpeechContext.state === 'running' && videoSpeechContext.currentTime < videoSpeechNextTime);
      const state = voiced ? 'speak' : botStatus.state;
      const key = voiced ? 'speak' : botStatus.key;
      if (videoFace.getAttribute('mode') !== state) videoFace.setAttribute('mode', state);
      videoFace.setSpeechAmplitude(features.level, features);
      ctx.fillStyle = '#050818';
      ctx.fillRect(0, 0, W, H);
      videoFace.renderToCanvas(canvas, nowMs);
      drawStatusGlow(ctx, W, H, state, nowMs);
      drawStatusPill(ctx, W, H, state, key, nowMs);
    }

    let videoFrameTs = 0;
    const drawAndWrite = () => {
      try {
        renderFaceFrame(performance.now());
        if (videoWriter && !videoWritePending) {
          try {
            videoWritePending = true;
            const ts = videoFrameTs;
            videoFrameTs += Math.round(1_000_000 / FPS);
            const frame = new VideoFrame(canvas, { timestamp: ts });
            videoWriter.write(frame).then(
              () => { videoWritePending = false; },
              (err) => {
                videoWritePending = false;
                console.warn('[tentaflow] videoWriter.write rejected', err);
              },
            );
            frame.close();
          } catch (e) {
            videoWritePending = false;
            console.warn('[tentaflow] VideoFrame push blad', e && e.message ? e.message : e);
          }
        }
      } catch (e) {
        console.warn('[tentaflow] video draw error:', e && e.message ? e.message : e);
      }
    };
    // Video draw loop lives in its own pool - the audio bridge WS reconnect
    // pump used to wipe every interval (including this draw loop) on every
    // hiccup, so the canvas froze and Teams kept showing whatever was on
    // the framebuffer when the draw stopped (usually mostly empty = black
    // tile).
    setInterval(drawAndWrite, Math.round(1000 / FPS));
    window.__tentaflowVideoAvailable = true;
    if (window.__tentaflowBridge) window.__tentaflowBridge.videoSetupDone = true;
    console.log('[tentaflow] Video injection zainicjalizowane (' + W + 'x' + H + ' @ ' + FPS + 'fps)');
    setInterval(() => {
      try {
        // Pixel readback: prove the draw loop actually paints into the canvas
        // backbuffer. If the centre pixel (where we render the wireframe) and
        // a corner pixel (the backdrop gradient) both come back zero, the
        // problem is upstream in canvas rendering (e.g. software GL stack
        // never produced any frames). If they come back coloured but Teams
        // still shows black, the captureStream / encoder side is dropping
        // frames despite a healthy canvas.
        const pCenter = ctx.getImageData(W / 2, H / 2, 1, 1).data;
        const pCorner = ctx.getImageData(8, 8, 1, 1).data;
        console.log('[tentaflow][video] tick muted=' + videoGenerator.muted +
          ' enabled=' + videoGenerator.enabled +
          ' canvasInDom=' + canvas.isConnected +
          ' canvasParent=' + (canvas.parentNode ? canvas.parentNode.nodeName : 'null') +
          ' centerRGBA=' + pCenter[0] + ',' + pCenter[1] + ',' + pCenter[2] + ',' + pCenter[3] +
          ' cornerRGBA=' + pCorner[0] + ',' + pCorner[1] + ',' + pCorner[2] + ',' + pCorner[3]);
      } catch (e) {
        console.warn('[tentaflow][video] tick read error:', e && e.message ? e.message : e);
      }
    }, 5000);
  }

  // A page timer can stop firing during a meeting. Schedule entire buffers
  // on the audio thread so playback continues even when rendering stalls.
  function handleMicPcm(i16) {
    if (!micGenerator || micGenerator.readyState !== 'live' || !i16.length) {
      console.warn('[tentaflow] microphone unavailable or empty PCM');
      return;
    }
    const ctx = videoSpeechContext;
    if (ctx.state === 'suspended') {
      ctx.resume().catch((error) => console.warn('[tentaflow] microphone resume failed', error));
    }
    const buffer = ctx.createBuffer(1, i16.length, TARGET_RATE);
    const samples = buffer.getChannelData(0);
    for (let i = 0; i < i16.length; i++) samples[i] = i16[i] / 32768;
    const source = ctx.createBufferSource();
    source.buffer = buffer;
    source.connect(speechAnalyser);
    source.onended = () => {
      source.disconnect();
      console.log('[tentaflow] microphone buffer finished', buffer.duration, ctx.state);
    };
    const start = videoSpeechNextTime > ctx.currentTime ? videoSpeechNextTime : ctx.currentTime + 0.04;
    source.start(start);
    videoSpeechNextTime = start + buffer.duration;
  }

  // --------------------------------------------------------------------------
  // Bootstrap
  // --------------------------------------------------------------------------
  // ==========================================================================
  // EARLY MediaStreamTrack.prototype.stop GUARD
  // ==========================================================================
  // Teams po replaceTrack(naszGeneratorTrack) wywoluje .stop() na tym track
  // jako anti-spoofing - wynik widzielismy w videoWriter "Stream closed"
  // od pierwszego write'a. Patch blokuje stop() na naszych singletonach
  // (window.__tentaflowMicGenerator, __tentaflowVideoTrack). Teams moze
  // wolac, my pomijamy i dalej pchamy frames przez writer.
  try {
    const TrackProto = (typeof MediaStreamTrack !== 'undefined') ? MediaStreamTrack.prototype : null;
    if (TrackProto && TrackProto.stop) {
      const origStop = TrackProto.stop;
      TrackProto.stop = function () {
        if (this === window.__tentaflowMicGenerator
          || this === window.__tentaflowVideoTrack) {
          console.log('[tentaflow] track.stop() zablokowany dla generatora '
            + (this.kind || ''));
          return;
        }
        return origStop.call(this);
      };
    }
  } catch (e) {
    console.warn('[tentaflow] track.stop guard blad', e);
  }

  // ==========================================================================
  // EARLY navigator.mediaDevices.enumerateDevices OVERRIDE
  // ==========================================================================
  // Teams light-meetings dla anonim joinerow w Docker (bez real camera) widzi
  // pusty kontener "videoinput" / "audioinput" przez enumerateDevices i pokazuje
  // baner "Teams needs permission to access your camera". Jesli enumerate
  // zwraca minimum jedna fake camerę + mic, Teams uznaje urządzenie za istniejace
  // i wpina track do pc.transceiver. Wstawiamy syntetyczne entries DOOKOLA
  // tego co Chromium zwraca z faktycznego enumerate (jesli cos zwraca).
  try {
    if (navigator.mediaDevices && navigator.mediaDevices.enumerateDevices) {
      const origEnum = navigator.mediaDevices.enumerateDevices.bind(navigator.mediaDevices);
      navigator.mediaDevices.enumerateDevices = async function () {
        const real = await origEnum();
        const hasVideoIn = real.some((d) => d.kind === 'videoinput');
        const hasAudioIn = real.some((d) => d.kind === 'audioinput');
        const hasAudioOut = real.some((d) => d.kind === 'audiooutput');
        const fake = [];
        if (!hasVideoIn) fake.push({
          deviceId: 'tentaflow-camera-default',
          groupId: 'tentaflow-group',
          kind: 'videoinput',
          label: 'TentaFlow Camera',
        });
        if (!hasAudioIn) fake.push({
          deviceId: 'tentaflow-mic-default',
          groupId: 'tentaflow-group',
          kind: 'audioinput',
          label: 'TentaFlow Microphone',
        });
        if (!hasAudioOut) fake.push({
          deviceId: 'tentaflow-speaker-default',
          groupId: 'tentaflow-group',
          kind: 'audiooutput',
          label: 'TentaFlow Speaker',
        });
        return real.concat(fake);
      };
    }
  } catch (e) {
    console.warn('[tentaflow] enumerateDevices override blad', e);
  }

  // ==========================================================================
  // EARLY navigator.permissions.query OVERRIDE
  // ==========================================================================
  // Teams light-meetings sprawdza camera/microphone permission state przez
  // `navigator.permissions.query({name:'camera'})` zanim wpina track do
  // pc.transceiver. Mimo CDP setPermission Granted, query potrafi zwrocic
  // 'prompt' albo 'denied' w light-meetings flow (race miedzy permission
  // store a check). Jesli Teams widzi nie-'granted', pokazuje banner "Teams
  // needs permission to access your camera" i NIE wysyla video track.
  // Wymuszamy 'granted' dla camera + microphone na poziomie Permissions API.
  try {
    if (navigator.permissions && navigator.permissions.query) {
      const origQuery = navigator.permissions.query.bind(navigator.permissions);
      navigator.permissions.query = function (descriptor) {
        const name = descriptor && descriptor.name;
        if (name === 'camera' || name === 'microphone') {
          return Promise.resolve({
            state: 'granted',
            status: 'granted',
            onchange: null,
            addEventListener: function () {},
            removeEventListener: function () {},
            dispatchEvent: function () { return false; },
          });
        }
        return origQuery(descriptor);
      };
    }
  } catch (e) {
    console.warn('[tentaflow] permissions.query override blad', e);
  }

  // ==========================================================================
  // EARLY HOOKS - SYNCHRONICZNE, jeszcze przed DOMContentLoaded
  // ==========================================================================
  // Teams' bundle moze zawolac getUserMedia / new RTCPeerConnection ZANIM
  // DOMContentLoaded fires. Jesli nasze override'y nie sa wtedy gotowe, Teams
  // trafia na native gum -> Chrome odmawia (mimo setPermission Granted) -> Teams
  // pokazuje modal "Are you sure" sugerujacy klikanie camera icon w address
  // bar. Dlatego hooki ktore nie wymagaja DOM (gum override + RTC patch)
  // odpalamy natychmiast w IIFE, bez czekania na DOMContentLoaded. Video setup
  // wymaga DOM (canvas) i zostaje w bootstrap.
  try {
    hookRTCPeerConnection();
  } catch (e) {
    console.warn('[tentaflow] early hookRTCPeerConnection blad', e);
  }
  try {
    hookRenderedAudio();
  } catch (e) {
    console.warn('[tentaflow] early hookRenderedAudio blad', e);
  }
  try {
    setupMicInjection();
  } catch (e) {
    console.warn('[tentaflow] early setupMicInjection blad', e);
  }

  function bootstrap() {
    if (window.__tentaflowBridge && window.__tentaflowBridge.setupDone) {
      console.log('[tentaflow] bootstrap juz wykonany - pomijam');
      return;
    }
    // hookRTCPeerConnection + setupMicInjection juz odpalone w EARLY HOOKS
    // wyzej. Re-call jest no-op (oba sprawdzaja flag setupDone).
    try {
      hookRTCPeerConnection();
    } catch (e) {
      console.warn('[tentaflow] hookRTCPeerConnection blad', e);
    }
    setupVideoInjection().catch((e) => {
      window.__tentaflowVideoAvailable = false;
      console.warn('[tentaflow] setupVideoInjection failed', e);
    });
    try {
      setupMicInjection();
    } catch (e) {
      console.warn('[tentaflow] setupMicInjection blad', e);
    }
    try {
      scanAndAttach();
      installObserver();
    } catch (e) {
      console.warn('[tentaflow] install observer blad', e);
    }
    setInterval(function () {
      try { speakerTick(); } catch (e) { console.warn('[tentaflow] speakerTick blad', e); }
    }, SPEAKER_TICK_MS);
    connectWs();
    // Roster + active-speaker NIE leci juz przez WS - zasila je push CDP
    // bridge nizej (installTentaflowDomBridge), ktory tez zasila Arcs w
    // main.rs uzywane do STT extra_meta. Jeden kanal, mniej duplikatu.
    try {
      installTentaflowDomBridge();
    } catch (e) {
      console.warn('[tentaflow] installTentaflowDomBridge blad', e);
    }
    if (window.__tentaflowBridge) window.__tentaflowBridge.setupDone = true;
    console.log('[tentaflow] Bridge audio zainicjalizowany');
  }

  // ==========================================================================
  // Push-based DOM event bridge -> Rust (CDP binding `__tentaflowEvent`).
  // ==========================================================================
  // Zastepuje pollingowy `participant_scanner.rs` (`page.evaluate` co 3s)
  // i pollingowa petle `detect_meeting_progress` w browser.rs (`page.evaluate`
  // co 500ms-2s z body.innerText). MutationObserver fires na realnej zmianie
  // DOM; rAF dedupluje serie mutacji w jeden skan; 1s safety interval pokrywa
  // edge case'y gdy obserwator przegapi przejscie (np. iframe, dynamic root).
  //
  // Komunikacja: window.__tentaflowEvent(JSON.stringify({ type, ...data })).
  // Funkcja jest rejestrowana przez Rust przez CDP `Runtime.addBinding` przed
  // nawigacja do Teams (browser.rs::join_meeting -> dom_observer::start).
  function installTentaflowDomBridge() {
    let scheduled = false;
    let knownTiles = new Map(); // data-tid -> display name
    let lobbyEmitted = false;
    let joinedEmitted = false;
    let callEndedEmitted = false;
    let outOfCallSince = 0;
    // Teams re-renders the stage while switching layouts; a short absence is
    // not an ended call.
    const CALL_GONE_MS = 5000;

    // Only read while waiting in the lobby, where the page is small; a denied
    // request leaves the bot on a dead-end screen until the lobby grace ends.
    function lobbyDenied() {
      const text = ((document.body && document.body.innerText) || '').toLowerCase();
      return text.indexOf('denied your request') !== -1
        || text.indexOf('declined your request') !== -1
        || text.indexOf('odrzuci') !== -1
        || text.indexOf('odmówi') !== -1;
    }

    function inCall() {
      return !!(document.querySelector('#hangup-button')
        || document.querySelector('[data-tid="hangup-button"]')
        || document.querySelector('[data-tid="MixedStage-wrapper"]')
        || document.querySelector('[data-tid="stage-layouts-renderer"]'));
    }

    function emit(type, data) {
      if (typeof window.__tentaflowEvent !== 'function') return;
      try {
        const payload = Object.assign({ type: type }, data || {});
        window.__tentaflowEvent(JSON.stringify(payload));
      } catch (e) {
        // Cicho - binding moze byc nieobecny w niektorych iframe'ach.
      }
    }

    function detectLobby() {
      const tids = ['lobby-screen', 'lobby-wait-screen', 'prejoin-meeting-info',
        'lobby-waiting-room', 'calling-lobby-screen'];
      for (const t of tids) {
        if (document.querySelector('[data-tid="' + t + '"]')) return true;
      }
      // Phrase scan ograniczony do prejoin/lobby kontenerow - body.innerText
      // serializuje setki KB i kosztuje 30-150ms. Tu querySelectorAll po
      // konkretnych prefixach wyciaga ~5-50 elementow.
      const candidates = document.querySelectorAll(
        '[data-tid^="prejoin"], [data-tid^="lobby"], [data-tid="calling-lobby-screen"]');
      for (const el of candidates) {
        const text = (el.innerText || '').toLowerCase();
        if (text.indexOf('let you in') !== -1
          || text.indexOf("you're in the lobby") !== -1
          || text.indexOf('wpusci') !== -1
          || text.indexOf('admit') !== -1) return true;
      }
      return false;
    }

    function detectJoined() {
      // Najpierw NEGATYW: gdy widoczny prejoin lobby waiting "Hi, X. Someone
      // will let you in shortly." albo device picker - to jeszcze nie call.
      // Teams light-meetings odpalalo tu fals positive bo audio.srcObject
      // zywil ostro przed faktycznym admittem.
      const prejoinMarkers = [
        '[data-tid^="prejoin"]',
        '[data-tid="lobby-screen"]',
        '[data-tid="lobby-wait-screen"]',
        '[data-tid="lobby-waiting-room"]',
        '[data-tid="calling-lobby-screen"]',
        '[data-tid="prejoin-meeting-info"]',
      ];
      for (const sel of prejoinMarkers) {
        if (document.querySelector(sel)) return false;
      }
      // Stage musi byc obecny i miec realne tiles. W call surface to kafelki
      // uczestnikow ze streamem; w prejoin sam stage moze byc renderowany
      // bez tile'ow - wymagamy 2+ tiles zeby uniknac false positive.
      const stage = document.querySelector('[data-tid="MixedStage-wrapper"]')
        || document.querySelector('[data-tid="stage-layouts-renderer"]');
      if (stage) {
        const tileCount = stage.querySelectorAll('[data-tid][data-stream-type]').length;
        if (tileCount >= 2) return true;
      }
      // Roster badge >=2 = realnie kilka uczestnikow w call.
      const rosterBadge = document.querySelector('#roster-button [data-tid="toolbar-item-badge"]');
      if (rosterBadge) {
        const n = parseInt((rosterBadge.textContent || '').trim(), 10) || 0;
        if (n >= 2) return true;
      }
      return false;
    }

    // Cache OffscreenCanvas per kafelek z kamera. Klucz = data-tid kafelka.
    // Trzymamy canvas zeby nie alokowac go per klatka - drawImage + convertToBlob
    // jest tani gdy wymiary sie nie zmieniaja.
    const videoCanvases = new Map(); // data-tid -> { canvas, ctx, w, h }

    // Buduje listę kafelków łącząc trzy źródła Teams: kafelki sceny
    // (`[data-tid][data-stream-type]`), panel People (`participant-list-item`)
    // oraz dynamiczne `people-list-item*`. Deduplikacja po lower-case nazwie:
    // ten sam uczestnik widoczny w MixedStage + People to jeden wpis (in_stage
    // ∧ in_roster). Off-camera user, ktory NIE jest na scenie, ma in_stage=false
    // - bez tego pkt 1 z requirementu (sidebar) by go gubil.
    let openedPeople = false;
    function participantEmail(tile) {
      // Only Teams account metadata on a present participant is identity evidence.
      // Guests control their display names and headings may include invitees.
      if (!joinedEmitted || callEndedEmitted ||
          !['https://teams.microsoft.com', 'https://teams.live.com', 'https://teams.cloud.microsoft'].includes(location.origin) ||
          tile.closest('[data-tid*="invite"],[data-tid*="lobby"],[data-tid*="suggested"],[data-in-call="false"],[data-is-anonymous="true"]')) return null;
      const profile = tile.querySelector('[data-email],[data-upn],[data-user-principal-name],a[href^="mailto:"]');
      const value = tile.dataset.email || tile.dataset.upn || tile.dataset.userPrincipalName ||
        profile?.dataset.email || profile?.dataset.upn || profile?.dataset.userPrincipalName ||
        profile?.getAttribute('href')?.replace(/^mailto:/i, '').split('?')[0];
      if (!value || value.length > 254) return null;
      const email = value.trim().toLowerCase();
      return /^[^\s@<>]+@[^\s@<>]+\.[^\s@<>]+$/.test(email) ? email : null;
    }

    function collectRosterEntries() {
      if (joinedEmitted && !callEndedEmitted && !openedPeople) {
        const people = document.querySelector('#roster-button');
        if (people && !people.disabled) {
          openedPeople = true;
          if (people.getAttribute('aria-pressed') !== 'true' && people.getAttribute('aria-expanded') !== 'true'
              && !document.querySelector('[data-tid="people-roster"],[data-tid="participant-list-item"]')) people.click();
        }
      }
      const byKey = new Map(); // lower-case name -> entry
      function pushTile(tile, fromStage, fromRoster) {
        const name = tileDisplayName(tile);
        if (!name) return;
        const tid = tile.getAttribute('data-tid') || name;
        const streamType = tile.getAttribute('data-stream-type') || '';
        const hasVideoAttr = streamType === 'Video' || streamType.indexOf('Video') !== -1;
        const hasAudioAttr = streamType === 'Audio' || streamType.indexOf('Audio') !== -1;
        // Realny `<video>` z aktywnym MediaStream uznajemy jako has_video
        // niezaleznie od atrybutu - atrybut potrafi opozniac sie wzgledem
        // realnej negocjacji RTC.
        let hasLiveVideo = hasVideoAttr;
        if (!hasLiveVideo) {
          const v = tile.querySelector('video');
          if (v && v.srcObject && v.srcObject.getVideoTracks
              && v.srcObject.getVideoTracks().length > 0
              && v.videoWidth > 0) {
            hasLiveVideo = true;
          }
        }
        const email = participantEmail(tile);
        const key = email || name.toLowerCase();
        const prev = byKey.get(key);
        if (prev) {
          prev.has_video = prev.has_video || hasLiveVideo;
          prev.has_audio = prev.has_audio || hasAudioAttr;
          prev.in_stage = prev.in_stage || fromStage;
          prev.in_roster = prev.in_roster || fromRoster;
        } else {
          byKey.set(key, {
            email,
            id: tile.dataset.participantId || tile.dataset.userId || (fromRoster ? tid + ':' + name : tid),
            name: name,
            has_video: hasLiveVideo,
            has_audio: hasAudioAttr,
            in_stage: fromStage,
            in_roster: fromRoster,
          });
        }
      }
      // Kafelki sceny (video/audio strumienie aktywnych uczestnikow).
      document.querySelectorAll('[data-tid][data-stream-type]').forEach(function (t) {
        pushTile(t, true, false);
      });
      // Roster panel (sidebar People). Selektory pokrywaja wariacje light-meetings:
      // - `[data-tid="participant-list-item"]` (klasyczny full-meeting roster)
      // - `[data-tid^="people-list-item"]` (light-meetings w nowym UI)
      // - `[role="listitem"]` wewnatrz `[data-tid="people-roster"]` / `[data-tid="roster"]`
      const rosterSelectors = [
        '[data-tid="participant-list-item"]',
        '[data-tid^="people-list-item"]',
        '[data-tid="people-roster"] [role="listitem"]',
        '[data-tid="roster"] [role="listitem"]',
      ];
      document.querySelectorAll(rosterSelectors.join(',')).forEach(function (t) {
        pushTile(t, false, true);
      });
      return Array.from(byKey.values());
    }

    function captureFrames(now) {
      // Klatki dla kafelkow z aktywnym wideo. Bez zewnetrznych OffscreenCanvas
      // tainted issue: MediaStream z RTCPeerConnection nie ma origin per W3C
      // spec - canvas nie jest tainted, drawImage + convertToBlob dziala bez
      // crossOrigin issues. Dlatego nie potrzebujemy CORS proxy.
      const seen = new Set();
      const tiles = document.querySelectorAll('[data-tid][data-stream-type="Video"]');
      tiles.forEach(function (tile) {
        const tid = tile.getAttribute('data-tid');
        if (!tid) return;
        const name = tileDisplayName(tile);
        if (!name) return;
        const video = tile.querySelector('video');
        if (!video || !video.srcObject) return;
        if (typeof MediaStream === 'undefined' || !(video.srcObject instanceof MediaStream)) return;
        if (video.readyState < 2 || video.videoWidth <= 0) return;
        seen.add(tid);
        // Skala do max 320px szerokosci (zachowujac proporcje). Wiekszy
        // rozmiar dla podgladu w GUI nie ma sensu i zwieksza koszt JPEG encode.
        const targetW = Math.min(video.videoWidth, 320);
        const scale = targetW / video.videoWidth;
        const targetH = Math.max(1, Math.round(video.videoHeight * scale));
        let entry = videoCanvases.get(tid);
        if (!entry || entry.w !== targetW || entry.h !== targetH) {
          const canvas = (typeof OffscreenCanvas !== 'undefined')
            ? new OffscreenCanvas(targetW, targetH)
            : Object.assign(document.createElement('canvas'), { width: targetW, height: targetH });
          const ctx = canvas.getContext('2d');
          entry = { canvas: canvas, ctx: ctx, w: targetW, h: targetH };
          videoCanvases.set(tid, entry);
        }
        try {
          entry.ctx.drawImage(video, 0, 0, entry.w, entry.h);
        } catch (e) {
          return;
        }
        const toBlobPromise = entry.canvas.convertToBlob
          ? entry.canvas.convertToBlob({ type: 'image/jpeg', quality: 0.6 })
          : new Promise(function (resolve) {
              entry.canvas.toBlob(function (b) { resolve(b); }, 'image/jpeg', 0.6);
            });
        toBlobPromise.then(function (blob) {
          if (!blob) return;
          return blob.arrayBuffer().then(function (buf) {
            const bytes = new Uint8Array(buf);
            // btoa pracuje na binary string - chunked build, bez stack overflow
            // przy duzych tablicach (apply spread limit ~64k).
            let binary = '';
            const chunk = 0x8000;
            for (let i = 0; i < bytes.length; i += chunk) {
              binary += String.fromCharCode.apply(null, bytes.subarray(i, i + chunk));
            }
            const b64 = btoa(binary);
            emit('video_frame', {
              participant_id: tid,
              name: name,
              ts_ms: now,
              jpeg_b64: b64,
            });
          });
        }).catch(function () {});
      });
      // Prune cache dla kafelkow ktore zniknely - bez tego canvasy zywa az
      // do unload strony.
      for (const tid of Array.from(videoCanvases.keys())) {
        if (!seen.has(tid)) videoCanvases.delete(tid);
      }
    }

    function scan() {
      scheduled = false;
      try {
        if (!lobbyEmitted && detectLobby()) {
          lobbyEmitted = true;
          emit('lobby');
        }
        if (!joinedEmitted && detectJoined()) {
          joinedEmitted = true;
          emit('joined');
        }
        if (lobbyEmitted && !joinedEmitted && !callEndedEmitted && lobbyDenied()) {
          callEndedEmitted = true;
          emit('call_ended', { reason: 'lobby_denied' });
        }
        if (joinedEmitted && !callEndedEmitted) {
          if (inCall()) {
            outOfCallSince = 0;
          } else {
            const now = Date.now();
            if (outOfCallSince === 0) outOfCallSince = now;
            if (now - outOfCallSince >= CALL_GONE_MS) {
              callEndedEmitted = true;
              emit('call_ended', { reason: 'stage_gone' });
            }
          }
        }
        // Snapshot rosteru: zamiast diff per-tile emit'ujemy całą aktualną
        // listę jednym eventem. Native dom_observer porównuje z poprzednim
        // stanem znanym lokalnie, a router robi tylko broadcast - koszt
        // sieciowy = 1 RT zamiast N.
        const entries = collectRosterEntries();
        const current = new Map();
        for (const e of entries) {
          current.set(e.id, e);
        }
        // Skip jeśli stan rosteru się nie zmienił od poprzedniego scan'u -
        // unikamy zalewania routera identycznymi snapshotami przy idle Teams.
        let changed = current.size !== knownTiles.size;
        if (!changed) {
          for (const [tid, e] of current) {
            const prev = knownTiles.get(tid);
            if (!prev
                || prev.email !== e.email
                || prev.name !== e.name
                || prev.has_video !== e.has_video
                || prev.has_audio !== e.has_audio
                || prev.in_stage !== e.in_stage
                || prev.in_roster !== e.in_roster) {
              changed = true; break;
            }
          }
        }
        if (changed) {
          emit('roster_snapshot', { entries: entries });
          knownTiles = current;
        }

      } catch (e) {
        console.warn('[tentaflow] dom_bridge scan blad:', e);
      }
    }

    function schedule() {
      if (scheduled) return;
      scheduled = true;
      requestAnimationFrame(scan);
    }

    const obs = new MutationObserver(schedule);
    let safetyIntervalId = null;
    let videoCaptureIntervalId = null;
    function attach() {
      if (!document.body) {
        setTimeout(attach, 50);
        return;
      }
      obs.observe(document.body, {
        subtree: true,
        childList: true,
        attributes: true,
        attributeFilter: ['class', 'data-tid', 'aria-label', 'aria-pressed', 'data-stream-type']
      });
      schedule();
      // MutationObserver gubi zmiany w Shadow DOM oraz w React commit phase,
      // gdy mutacje są flushowane w microtasku przed pełnym attach observera
      // - interval safety-net pokrywa edge cases (Teams light-meetings,
      // dynamiczny iframe roster) bez polegania na DOM mutations. 1500 ms
      // jest na tyle rzadkie, ze koszt CPU pojedynczego scanu jest pomijalny.
      safetyIntervalId = setInterval(scan, 1500);
      const captureMs = (typeof window.__tentaflowVideoCaptureMs === 'number'
        && window.__tentaflowVideoCaptureMs > 0)
        ? window.__tentaflowVideoCaptureMs : 1000;
      videoCaptureIntervalId = setInterval(function () {
        captureFrames(Date.now());
      }, captureMs);
    }
    // Reset hook - jesli Rust kiedykolwiek zechce wymienic bridge w locie,
    // wywola __tentaflowDomBridgeReset() i poprzednie intervale przestana
    // zywic stary listener. Wczesniej brak cleanupu prowadzil do zombie
    // intervals przy hot-reloadzie skryptu.
    window.__tentaflowDomBridgeReset = function () {
      try { obs.disconnect(); } catch (_) {}
      if (safetyIntervalId) { clearInterval(safetyIntervalId); safetyIntervalId = null; }
      if (videoCaptureIntervalId) { clearInterval(videoCaptureIntervalId); videoCaptureIntervalId = null; }
      videoCanvases.clear();
    };
    attach();
    console.log('[tentaflow] DOM event bridge zainstalowany (push via addBinding)');

  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', bootstrap);
  } else {
    bootstrap();
  }
})();
