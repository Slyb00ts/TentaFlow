// =============================================================================
// File: modules/chat-audio.js - AudioPipeline (mic VAD + STT + LLM streaming +
// TTS + barge-in) for Chat audio mode. Owns the user microphone + AudioContext;
// emits user utterances to chat.js and plays the TTS audio chunks of the answer
// gaplessly. Caller drives the LLM stream subscription itself -
// AudioPipeline does not import ApiBinary so it stays UI-only.
// =============================================================================

import { openMicSource, floatToWav, rmsOf } from '../lib/mic-capture.js';
import { FaceSpeechAnalyser } from '../lib/face-speech.js';

// Keep enough PCM for a scheduling stall before starting or resuming.
// A short answer is flushed as soon as its stream ends.
const PCM_PREROLL_MS = 640;
const PCM_BLOCK_MS = 480;
const PCM_LOW_WATER_MS = 200;

// Parametry akustyczne. Komentarze WHY:
// - DEFAULT_RMS_THRESHOLD: 0.012 to RMS dla cichego pokoju z mikrofonem
//   laptopowym; wyzej = false negatives, nizej = false positives na hum.
// - HOLD_SILENCE_MS 800: za krotko (300ms) tnie mowe podczas pauz miedzy
//   slowami; za dlugo (1500ms) opóznia odpowiedz nieprzyjemnie.
// - MIN_SPEECH_MS 200: krotsze impulsy to klikniecia / szelesty.
// - PRE_PAD_MS 200: chcemy zachowac 200ms przed wykryciem speech, zeby STT
//   uslyszal poczatek slowa (RMS rozpoznaje speech dopiero po atak'u).
// - BARGE_IN_MS 250: 250ms ciagłej mowy podczas TTS = realny barge-in,
//   krocej = false positive od wlasnego TTS przeciekajacego przez glosnik.
const DEFAULTS = {
  sampleRate: 16000,
  frameMs: 50,
  rmsThreshold: 0.012,
  holdSilenceMs: 800,
  minSpeechMs: 200,
  minSilenceBeforeSpeechMs: 200,
  prePadMs: 200,
  bargeInMs: 250,
  // Barge-in podczas TTS: mic lapie wlasny glos AI mimo echoCancellation. Próg
  // = rmsThreshold*mult + poziom_wyjscia_TTS*echoFactor. Dzieki temu echo NIE
  // przerywa odpowiedzi (urywany tekst!), a wyrazna mowa usera z bliska - tak.
  bargeInThresholdMult: 3.0,
  bargeInEchoFactor: 0.6,
  maxRecordSec: 30,
  tailKeepSec: 2,
};

// Stany FSM. mapowanie na faceMode dzieje sie w _setState.
const STATES = {
  IDLE: 'idle',
  LISTENING: 'listening',
  TRANSCRIBING: 'transcribing',
  THINKING: 'thinking',
  SPEAKING: 'speaking',
};

const FACE_MODE = {
  idle: 'idle',
  listening: 'listen',
  transcribing: 'think',
  thinking: 'think',
  speaking: 'speak',
};

export class AudioPipeline {
  constructor(opts) {
    if (!opts || !opts.faceHandle) {
      throw new Error('AudioPipeline: faceHandle is required');
    }
    this.opts = { ...DEFAULTS, ...(opts.config || {}) };
    this.conv = opts.conv || null;
    this.faceHandle = opts.faceHandle;
    this.onUserUtterance = opts.onUserUtterance || (() => {});
    // Binarny most: emituje całą wypowiedź (WAV Uint8Array + sampleRate) do
    // callera, który odpala flow przez FlowInvoke. Flow robi STT→LLM→TTS.
    this.onUtteranceAudio = opts.onUtteranceAudio || (() => {});
    this.onStateChange = opts.onStateChange || (() => {});
    // Live transcript hooks: the VAD edge (the user started / stopped talking)
    // and every scheduled TTS chunk with its text and real audio duration, so
    // the UI can follow the words being spoken.
    this.onVadChange = opts.onVadChange || (() => {});
    this.onPlaybackChunk = opts.onPlaybackChunk || (() => {});
    this.onError = opts.onError || (() => {});
    this.bargeInAbort = opts.bargeInAbort || (() => {});
    this.i18n = opts.i18n || { t: (k) => k };

    this.state = STATES.IDLE;
    this.muted = false;
    // Set while the server link is down: the mic stays open but nothing is
    // captured, sent or played, and the user's own mute choice is untouched.
    this.suspended = false;
    this.speakerMuted = false;

    // Audio graph
    this.mic = null;
    this.audioCtx = null;
    this.pendingMic = null;
    this.analyser = null;

    // Bufor PCM (Float32Array per ramka). Trzymamy tail wzgledem max ramek
    // = (tailKeepSec + maxRecordSec) - po wyslaniu STT zachowujemy tail dla
    // ciaglosci. Limit chronie przed RAM leak gdy uzytkownik mówi non-stop.
    this.pcmFrames = [];
    this.pcmTotalSamples = 0;
    this.frameSampleRate = 0; // ustawiony w start() z audioCtx.sampleRate

    // VAD state
    this.vadInSpeech = false;
    this.speechStartFrameIdx = 0;
    this.silenceMsAccumulated = 0;
    this.speechMsAccumulated = 0;
    this.silenceSinceSpeechEnd = 0;
    this.adaptiveThreshold = this.opts.rmsThreshold;
    this.lastSpeechAt = 0;
    this.continuousSpeechMs = 0;

    // Push-to-talk override
    this.pttActive = false;

    // Barge-in
    this.bargeInSpeechMs = 0;

    // TTS queue
    // Surowe chunki audio (WAV bytes) z flow. Planujemy je na osi czasu
    // AudioContext (gapless) zamiast <audio>+onended (zawodne: latencja grafu,
    // niepewny onended -> nakladanie + leak RAF).
    this.ttsQueue = [];
    this.streamComplete = false;
    this.pendingPcm = null;
    this.ttsSources = new Set(); // aktywne AudioBufferSourceNode
    this.pcmTimeline = null;
    this.ttsNextStartTime = 0; // kursor planowania na audioCtx.currentTime
    this.ttsPumping = false; // serializacja decode'u kolejki
    this.ttsGen = 0; // bump przy stop/barge-in - porzuca chunk dekodowany w locie
    this.ttsGain = null; // master gain (mute speakera) -> analyser -> destination
    this.ttsAbortController = null;
    this.sttAbortController = null;

    // RAF tick
    this.rafId = null;
    this.lastTickAt = 0;

    // TTS amplitude monitoring (osobny analyser dla audio output).
    this.ttsAnalyser = null;
    this.ttsAmpRafId = null;
    this.lastTtsRms = 0; // poziom wyjscia TTS - echo-guard dla barge-in
  }

  isMuted() {
    return this.muted;
  }

  // ---- Lifecycle ---------------------------------------------------------

  async start() {
    if (this.state !== STATES.IDLE || this.pendingMic) return;
    const pending = openMicSource({ onFrame: (frame) => this._onWorkletFrame(frame) });
    this.pendingMic = pending;
    try {
      const mic = await pending;
      // The user can leave chat while the permission dialog is open.
      if (this.pendingMic !== pending) {
        mic.close();
        return;
      }
      this.mic = mic;
      this.audioCtx = mic.audioCtx;
      this.analyser = mic.analyser;
      this.frameSampleRate = mic.frameSampleRate;
      if (this.muted) this.mute(true);
    } finally {
      if (this.pendingMic === pending) this.pendingMic = null;
    }
    this._setState(STATES.LISTENING);
    this._startRaf();
  }

  stop() {
    this._stopRaf();
    this._stopTtsAmpRaf();
    this._abortStt();
    this._stopActiveTts(true);
    this.ttsQueue = [];
    this.streamComplete = false;

    this.pendingMic = null;
    this.mic?.close();
    this.mic = null;
    this.audioCtx = null;
    this.analyser = null;
    this.ttsGain = null;
    this.ttsAnalyser = null;
    this.pcmTimeline = null;
    this.ttsNextStartTime = 0;
    this.pcmFrames = [];
    this.pcmTotalSamples = 0;
    this.vadInSpeech = false;
    this.muted = false;

    this._setState(STATES.IDLE);
  }

  // Soft abort - zatrzymuje aktywny pipeline (STT in-flight + TTS), ale
  // zostawia mic + AudioContext. Uzywane przez "Przerwij" button.
  abort() {
    this._abortStt();
    this._stopActiveTts(true);
    this.ttsQueue = [];
    this.streamComplete = false;
    this.bargeInAbort();
    this._resetVad();
    this._setState(STATES.LISTENING);
  }

  // Barge-in - wywolywane gdy podczas SPEAK wykryta zostanie wystarczajaco
  // dluga mowa uzytkownika. Tnie aktywne TTS, abortuje LLM stream przez
  // callback i zostawia mic w trybie listen (juz jestesmy w trakcie speech).
  interruptBot() {
    this._stopActiveTts(true);
    this.ttsQueue = [];
    this.streamComplete = false;
    this.bargeInAbort();
    this._setState(STATES.LISTENING);
  }

  mute(muted) {
    this.muted = !!muted;
    if (this.mic) {
      for (const t of this.mic.mediaStream.getAudioTracks()) t.enabled = !this.muted;
    }
    if (this.muted) {
      this._resetVad();
      this.pttActive = false;
      this.faceHandle.setListenAmplitude(0);
      this.onVadChange(false);
    }
    this._syncFaceMode();
  }

  // Muting disables only the input. The output analyser still drives the mouth.
  _syncFaceMode() {
    const inactive = this.suspended || (this.muted && this.state === STATES.LISTENING);
    this.faceHandle.setMode(inactive ? 'idle' : FACE_MODE[this.state]);
  }

  // Server link lost / back: stop everything in flight without touching the
  // mute flags, so the dock keeps showing what the user chose.
  setSuspended(suspended) {
    this.suspended = !!suspended;
    if (this.suspended) {
      this._abortStt();
      this._stopActiveTts(true);
      this.ttsQueue = [];
      this.streamComplete = false;
      this._resetVad();
      this.faceHandle.setListenAmplitude(0);
      this.onVadChange(false);
    }
    this._syncFaceMode();
  }

  toggleSpeaker() {
    this.speakerMuted = !this.speakerMuted;
    if (this.ttsGain) {
      this.ttsGain.gain.value = this.speakerMuted ? 0 : 1;
    }
    return this.speakerMuted;
  }

  pushToTalkStart() {
    // Manualny override - uzytkownik trzyma Spacje. Wymusza speech-mode,
    // ignoruje VAD threshold do momentu pushToTalkEnd().
    if (this.state !== STATES.LISTENING) return;
    if (this.muted || this.suspended) return;
    this.pttActive = true;
    if (!this.vadInSpeech) {
      this._onSpeechStart();
    }
  }

  pushToTalkEnd() {
    if (!this.pttActive) return;
    this.pttActive = false;
    if (this.vadInSpeech) {
      // Kierujemy do natychmiastowego end-of-utterance - uzytkownik puscil
      // klawisz, czekamy na transkrypcje.
      this._onSpeechEnd();
    }
  }

  // ---- Caller-driven flow response feed ---------------------------------
  // Flow (przez binary FlowInvoke) odsyła gotowe audio + tekst. chat.js woła
  // playAudioChunk dla każdego audio chunka i finishResponse na końcu stream'u.
  // Tekst trafia do bąbla po stronie chat.js, nie tutaj.

  // `text` is the slice of the answer the chunk speaks; the transcript follows it.
  playAudioChunk(bytes, mime, text, sampleRate) {
    if (!this.audioCtx || !bytes || bytes.byteLength === 0) return;
    if (mime !== 'audio/pcm') {
      this._flushPcm();
      this._enqueueAudio({ bytes, mime: mime || 'audio/wav', text: text || '' });
      return;
    }
    const data = bytes instanceof ArrayBuffer
      ? new Uint8Array(bytes)
      : new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    if (!data.length || data.length % 2 || !Number.isInteger(sampleRate) || sampleRate <= 0) {
      this.onError(new Error('Invalid PCM16 audio frame'));
      return;
    }
    // Never join two synthesis passes: each has its own transcript timeline.
    if (text || (this.pendingPcm && this.pendingPcm.sampleRate !== sampleRate)) this._flushPcm();
    const block = this.pendingPcm ??= { frames: [], length: 0, text, sampleRate, timer: null };
    block.frames.push(data);
    block.length += data.length;
    const bufferedMs = (this.ttsNextStartTime - this.audioCtx.currentTime) * 1000;
    const targetMs = bufferedMs <= 0 ? PCM_PREROLL_MS : PCM_BLOCK_MS;
    if (block.length * 1000 >= targetMs * sampleRate * 2 ||
        (bufferedMs > 0 && bufferedMs < PCM_LOW_WATER_MS)) {
      this._flushPcm();
    } else if (bufferedMs <= 0 && block.timer === null) {
      // A brief acknowledgement can be shorter than preroll while tools run.
      block.timer = setTimeout(() => this._flushPcm(), PCM_PREROLL_MS);
    } else if (bufferedMs > 0 && block.timer === null) {
      // A stalled connection may not deliver another frame before playback
      // reaches this block. Schedule what we have before the queue runs dry.
      block.timer = setTimeout(() => this._flushPcm(), bufferedMs - PCM_LOW_WATER_MS);
    }
  }

  _flushPcm() {
    const block = this.pendingPcm;
    if (!block) return;
    clearTimeout(block.timer);
    this.pendingPcm = null;
    const bytes = new Uint8Array(block.length);
    let offset = 0;
    for (const frame of block.frames) {
      bytes.set(frame, offset);
      offset += frame.length;
    }
    this._enqueueAudio({ bytes, mime: 'audio/pcm', sampleRate: block.sampleRate, text: block.text });
  }

  beginBackgroundResponse() {
    if (this.state !== STATES.LISTENING || this.suspended || this.vadInSpeech || this.pttActive) return false;
    this.streamComplete = false;
    this._setState(STATES.THINKING);
    return true;
  }

  finishResponse() {
    this._flushPcm();
    this.streamComplete = true;
    if (!this.ttsPumping && this.pcmTimeline) this.pcmTimeline.complete = true;
    if (this.ttsSources.size === 0 && this.ttsQueue.length === 0 && !this.ttsPumping) {
      // Pusta odpowiedź albo całe audio już odtworzone - wracamy do listen.
      this._setState(STATES.LISTENING);
    }
  }

  feedAssistantError(_err) {
    // Caller juz zatoastowal blad - my tylko sprzatamy lokalny stan.
    this.streamComplete = true;
    this.ttsQueue = [];
    this._stopActiveTts(true);
    this._setState(STATES.LISTENING);
  }

  // ---- Worklet frame ingestion ------------------------------------------

  _onWorkletFrame(frame) {
    if (!frame || frame.length === 0) return;
    if (this.muted || this.suspended) return;

    this.pcmFrames.push(frame);
    this.pcmTotalSamples += frame.length;

    // Trim tail - keep maxRecordSec + tailKeepSec worth of data.
    const maxSamples = (this.opts.maxRecordSec + this.opts.tailKeepSec) * this.frameSampleRate;
    while (this.pcmTotalSamples > maxSamples && this.pcmFrames.length > 1) {
      const dropped = this.pcmFrames.shift();
      this.pcmTotalSamples -= dropped.length;
      // Jesli speech start wskazywal na drop'niete ramki - przesun w lewo
      // (clamp do 0). To rzadkie - uzytkownik mowiacy ciagle 30s+.
      if (this.vadInSpeech) {
        this.speechStartFrameIdx = Math.max(0, this.speechStartFrameIdx - 1);
      }
    }
  }

  // ---- RAF / VAD --------------------------------------------------------

  _startRaf() {
    if (this.rafId !== null) return;
    this.lastTickAt = performance.now();
    const tick = () => {
      this.rafId = requestAnimationFrame(tick);
      this._tick();
    };
    this.rafId = requestAnimationFrame(tick);
  }

  _stopRaf() {
    if (this.rafId !== null) {
      cancelAnimationFrame(this.rafId);
      this.rafId = null;
    }
  }

  _tick() {
    if (!this.analyser || this.muted || this.suspended) {
      this.faceHandle.setListenAmplitude(0);
      this.lastTickAt = performance.now();
      return;
    }
    const now = performance.now();
    const dtMs = Math.min(200, now - this.lastTickAt);
    this.lastTickAt = now;

    // RMS z analyser time-domain - wystarczajacy proxy dla VAD.
    const buf = new Float32Array(this.analyser.fftSize);
    this.analyser.getFloatTimeDomainData(buf);
    const rms = rmsOf(buf);

    // Aktualizuj amplitude twarzy w listen state.
    if (this.state === STATES.LISTENING) {
      // Skala perceptualna - RMS rzadko przekracza 0.3 dla normalnej mowy,
      // wiec mnozymy by uzyskac ladny zakres 0..1 dla animacji.
      this.faceHandle.setListenAmplitude(Math.min(1, rms * 4));
    }

    // VAD logika - driver speech/silence detection.
    this._vadStep(rms, dtMs);

    // Barge-in monitor - niezalezny od VAD, dziala w SPEAK state.
    if (this.state === STATES.SPEAKING) {
      this._bargeInStep(rms, dtMs);
    }

    // Adaptacja threshold - dluga cisza podnosi prog (false negative na
    // bardzo cichym mikrofonie ulatwiamy), dluga ciagla mowa tez podnosi
    // (chroni przed hałasem stałym typu wentylator).
    this._adaptThreshold(rms, dtMs);
  }

  _vadStep(rms, dtMs) {
    if (this.state !== STATES.LISTENING && this.state !== STATES.SPEAKING) return;
    // W SPEAKING VAD nie startuje regularnego utterance - robi to dopiero
    // _bargeInStep, a my tu tylko liczymy threshold dla niego.
    if (this.state === STATES.SPEAKING) return;

    const threshold = this.adaptiveThreshold;
    const isSpeech = this.pttActive || rms >= threshold;

    if (isSpeech) {
      if (!this.vadInSpeech) {
        this.speechMsAccumulated += dtMs;
        if (this.speechMsAccumulated >= this.opts.minSpeechMs) {
          // Debounce: wymagaj minSilenceBeforeSpeechMs ciszy od konca poprzedniej
          // wypowiedzi, zeby ogon poprzedniej mowy nie retriggerowal nowej.
          // UWAGA: `silenceSinceSpeechEnd` sprawdzamy PRZED wyzerowaniem - zeruje
          // sie dopiero gdy faktycznie startujemy wypowiedz, inaczej kazda
          // kolejna mowa po pierwszej widzialaby 0 i byla blokowana na zawsze.
          if (this.lastSpeechAt > 0 && this.silenceSinceSpeechEnd < this.opts.minSilenceBeforeSpeechMs) {
            this.speechMsAccumulated = 0;
            return;
          }
          this.silenceSinceSpeechEnd = 0;
          this._onSpeechStart();
        }
      } else {
        this.silenceMsAccumulated = 0;
        this.continuousSpeechMs += dtMs;
      }
    } else {
      if (this.vadInSpeech) {
        this.silenceMsAccumulated += dtMs;
        if (this.silenceMsAccumulated >= this.opts.holdSilenceMs && !this.pttActive) {
          this._onSpeechEnd();
        }
      } else {
        // Cisza w trybie listen - accumulate dla minSilenceBeforeSpeech.
        this.silenceSinceSpeechEnd += dtMs;
        this.speechMsAccumulated = 0;
      }
    }
  }

  _onSpeechStart() {
    this.vadInSpeech = true;
    this.silenceMsAccumulated = 0;
    this.continuousSpeechMs = 0;
    this.onVadChange(true);
    // Zapamietaj index ramki PCM, od ktorej wycinamy utterance - z prepad'em.
    const prePadSamples = (this.opts.prePadMs / 1000) * this.frameSampleRate;
    let cumulative = 0;
    let startIdx = this.pcmFrames.length;
    for (let i = this.pcmFrames.length - 1; i >= 0; i--) {
      cumulative += this.pcmFrames[i].length;
      startIdx = i;
      if (cumulative >= prePadSamples) break;
    }
    this.speechStartFrameIdx = startIdx;
    this.lastSpeechAt = performance.now();
  }

  async _onSpeechEnd() {
    if (!this.vadInSpeech) return;
    this.vadInSpeech = false;
    this.speechMsAccumulated = 0;
    this.silenceMsAccumulated = 0;
    this.onVadChange(false);

    // Zlep ramki od speechStartFrameIdx do konca w jeden Float32Array.
    const frames = this.pcmFrames.slice(this.speechStartFrameIdx);
    let total = 0;
    for (const f of frames) total += f.length;
    if (total < (this.opts.minSpeechMs / 1000) * this.frameSampleRate) {
      // Za malo - false positive, wracamy do listen bez STT.
      return;
    }
    const merged = new Float32Array(total);
    let off = 0;
    for (const f of frames) { merged.set(f, off); off += f.length; }

    // Po wylowieniu utterance trim PCM bufor do tail - ciagle nasluchujemy.
    // Zachowujemy ostatnie tailKeepSec na wypadek gdyby uzytkownik kontynuowal.
    const tailSamples = this.opts.tailKeepSec * this.frameSampleRate;
    let newFrames = [];
    let newTotal = 0;
    for (let i = this.pcmFrames.length - 1; i >= 0; i--) {
      newFrames.unshift(this.pcmFrames[i]);
      newTotal += this.pcmFrames[i].length;
      if (newTotal >= tailSamples) break;
    }
    this.pcmFrames = newFrames;
    this.pcmTotalSamples = newTotal;

    this._setState(STATES.TRANSCRIBING);

    // Binarny most: NIE robimy STT po REST. Emitujemy całą wypowiedź (WAV) do
    // callera, który odpala flow przez binary FlowInvoke. Flow robi
    // STT→LLM→TTS i odsyła przeplatane tekst+audio (playAudioChunk +
    // onUserUtterance dla transkryptu).
    const wav = floatToWav(merged, this.frameSampleRate, 16000);
    this._setState(STATES.THINKING);
    this.streamComplete = false;
    this.onUtteranceAudio(wav, this.frameSampleRate >= 16000 ? 16000 : this.frameSampleRate);
  }

  _abortStt() {
    if (this.sttAbortController) {
      try { this.sttAbortController.abort(); } catch { /* ignore */ }
      this.sttAbortController = null;
    }
  }

  // ---- Barge-in ---------------------------------------------------------

  _bargeInStep(rms, dtMs) {
    // Echo-guard: mic lapie wlasny glos AI (echo) mimo echoCancellation. Próg
    // barge-in podnosimy o czesc poziomu wyjscia TTS - echo nie przerywa
    // odpowiedzi (urywany tekst), a wyrazna mowa usera z bliska przekracza próg.
    const guard =
      this.adaptiveThreshold * this.opts.bargeInThresholdMult +
      this.lastTtsRms * this.opts.bargeInEchoFactor;
    if (rms >= guard) {
      this.bargeInSpeechMs += dtMs;
      if (this.bargeInSpeechMs >= this.opts.bargeInMs) {
        this.bargeInSpeechMs = 0;
        this.interruptBot();
      }
    } else {
      this.bargeInSpeechMs = Math.max(0, this.bargeInSpeechMs - dtMs * 0.5);
    }
  }

  // ---- Adaptive threshold ----------------------------------------------

  _adaptThreshold(rms, dtMs) {
    // Trzymamy thresh w okolicy default'a, ale gdy >=10s ciagle "speech"
    // bez VAD startu - to znaczy ze RMS baseline jest powyzej, podnosimy.
    if (this.continuousSpeechMs > 10_000 && this.adaptiveThreshold < this.opts.rmsThreshold * 1.2) {
      this.adaptiveThreshold *= 1.05;
      this.continuousSpeechMs = 0;
    }
    // Pasywne dryfowanie z powrotem do default'u - wolne, zeby nie kasowac
    // adaptacji w 5s.
    if (this.adaptiveThreshold > this.opts.rmsThreshold) {
      this.adaptiveThreshold -= (this.adaptiveThreshold - this.opts.rmsThreshold) * 0.0001 * dtMs;
    }
    void rms;
  }

  _resetVad() {
    this.vadInSpeech = false;
    this.silenceMsAccumulated = 0;
    this.speechMsAccumulated = 0;
    this.silenceSinceSpeechEnd = 0;
    this.continuousSpeechMs = 0;
    this.bargeInSpeechMs = 0;
  }

  // ---- Audio playback (gapless scheduling) ------------------------------
  // Chunki audio (WAV bytes) z flow planujemy na osi czasu AudioContext: kazdy
  // start = max(now, kursor); kursor += dlugosc bufora. Daje brak nakladania i
  // luk. <audio>+createMediaElementSource+onended bylo zawodne (latencja grafu,
  // niepewny onended) - stad nakladajace sie zdania i spinning RAF (100% CPU).

  // Persistent graf wyjsciowy: master gain (mute speakera) -> analyser (RMS dla
  // twarzy) -> destination. Tworzony raz, kazdy BufferSource sie do niego pina.
  _ensureTtsGraph() {
    if (!this.audioCtx || this.audioCtx.state === 'closed') return null;
    if (!this.ttsGain) {
      this.ttsGain = this.audioCtx.createGain();
      this.ttsGain.gain.value = this.speakerMuted ? 0 : 1;
      this.ttsAnalyser = this.audioCtx.createAnalyser();
      this.ttsAnalyser.fftSize = 1024;
      this.ttsAnalyser.smoothingTimeConstant = 0.5;
      this.ttsGain.connect(this.ttsAnalyser);
      this.ttsAnalyser.connect(this.audioCtx.destination);
    }
    return this.ttsGain;
  }

  _enqueueAudio(item) {
    if (!item || !item.bytes || item.bytes.length === 0) return;
    this.ttsQueue.push(item);
    this._pumpTtsQueue();
  }

  // Dekoduje i planuje chunki po kolei. Serializowany flagą `ttsPumping`, bo
  // `decodeAudioData` jest async - bez tego dwa wywolania scigalyby sie o kursor.
  async _pumpTtsQueue() {
    if (this.ttsPumping) return;
    this.ttsPumping = true;
    try {
      while (this.ttsQueue.length > 0) {
        if (!this.audioCtx || this.audioCtx.state === 'closed') {
          this.ttsQueue = [];
          break;
        }
        const item = this.ttsQueue.shift();
        const gen = this.ttsGen;
        if (this.audioCtx.state === 'suspended') {
          try { await this.audioCtx.resume(); } catch { /* ignore */ }
        }
        let audioBuffer;
        try {
          const b = item.bytes;
          const view = b instanceof ArrayBuffer
            ? new DataView(b)
            : new DataView(b.buffer, b.byteOffset, b.byteLength);
          if (item.mime === 'audio/pcm') {
            audioBuffer = this.audioCtx.createBuffer(1, view.byteLength / 2, item.sampleRate);
            const samples = audioBuffer.getChannelData(0);
            for (let i = 0; i < samples.length; i++) {
              samples[i] = view.getInt16(i * 2, true) / 32768;
            }
          } else {
            // decodeAudioData takes ownership of its input.
            const copy = view.buffer.slice(view.byteOffset, view.byteOffset + view.byteLength);
            audioBuffer = await this.audioCtx.decodeAudioData(copy);
          }
        } catch (err) {
          this.onError(err);
          continue;
        }
        // Stan mogl sie zmienic w trakcie await (stop/barge-in zamknal ctx
        // albo wyczyscil kolejke) - porzuc ten chunk zamiast grac po przerwaniu.
        if (gen !== this.ttsGen) continue;
        if (!this.audioCtx || this.audioCtx.state === 'closed') break;
        const gain = this._ensureTtsGraph();
        if (!gain) break;

        const src = this.audioCtx.createBufferSource();
        src.buffer = audioBuffer;
        src.connect(gain);

        const now = this.audioCtx.currentTime;
        // Reserve one frame of jitter tolerance at startup, never between frames.
        const pcm = item.mime === 'audio/pcm';
        const startAt = this.ttsNextStartTime > now
          ? this.ttsNextStartTime : now + (pcm ? 0.08 : 0);
        src.start(startAt);
        this.ttsNextStartTime = startAt + audioBuffer.duration;
        this.ttsSources.add(src);
        if (pcm && item.text) {
          if (this.pcmTimeline) this.pcmTimeline.complete = true;
          this.pcmTimeline = { startAt, durationMs: 0, complete: false };
        }
        if (pcm && this.pcmTimeline) {
          this.pcmTimeline.durationMs = (this.ttsNextStartTime - this.pcmTimeline.startAt) * 1000;
        }
        this._setState(STATES.SPEAKING);
        if (item.text) {
          this.onPlaybackChunk({
            text: item.text,
            startsInMs: Math.max(0, (startAt - now) * 1000),
            durationMs: audioBuffer.duration * 1000,
            timeline: pcm ? this.pcmTimeline : null,
          });
        }

        this._startTtsAmpRaf();

        src.onended = () => {
          this.ttsSources.delete(src);
          try { src.disconnect(); } catch { /* ignore */ }
          if (this.ttsSources.size || this.ttsQueue.length || this.ttsPumping) return;
          if (this.streamComplete) {
            this._setState(STATES.LISTENING);
          } else {
            // Keep the turn open while the agent works. Ignore short network stalls.
            setTimeout(() => {
              if (gen === this.ttsGen && !this.streamComplete && !this.ttsSources.size &&
                  !this.ttsQueue.length && !this.pendingPcm && !this.ttsPumping &&
                  this.state === STATES.SPEAKING) {
                this._setState(STATES.THINKING);
              }
            }, PCM_PREROLL_MS);
          }
        };
      }
    } finally {
      this.ttsPumping = false;
      if (this.streamComplete && this.pcmTimeline) this.pcmTimeline.complete = true;
      // Jesli kolejka pusta, nic nie gra, a stream skonczony - wroc do listen
      // (gdy ostatni `onended` wyscignal `ttsPumping=false`).
      if (
        this.ttsSources.size === 0 &&
        this.ttsQueue.length === 0 &&
        this.streamComplete &&
        this.state === STATES.SPEAKING
      ) {
        this._setState(STATES.LISTENING);
      }
    }
  }

  _stopActiveTts(_drop) {
    clearTimeout(this.pendingPcm?.timer);
    this.pendingPcm = null;
    this.ttsGen = (this.ttsGen + 1) | 0;
    if (this.ttsAbortController) {
      try { this.ttsAbortController.abort(); } catch { /* ignore */ }
      this.ttsAbortController = null;
    }
    for (const src of this.ttsSources) {
      try { src.onended = null; src.stop(); src.disconnect(); } catch { /* ignore */ }
    }
    this.ttsSources.clear();
    this.pcmTimeline = null;
    this.ttsNextStartTime = 0;
    this._stopTtsAmpRaf();
  }

  _startTtsAmpRaf() {
    if (this.ttsAmpRafId !== null) return;
    if (!this.ttsAnalyser) return;
    const speech = new FaceSpeechAnalyser(this.ttsAnalyser);
    const tick = () => {
      // Zyje tylko dopoki cos faktycznie gra. Brak aktywnych source'ow albo
      // analysera = stop (NIE reschedule przed sprawdzeniem) - to gwarantuje ze
      // RAF nie kreci sie w nieskonczonosc po zakonczeniu audio.
      if (!this.ttsAnalyser || this.ttsSources.size === 0) {
        this.ttsAmpRafId = null;
        this.faceHandle.setSpeechAmplitude(0);
        return;
      }
      this.ttsAmpRafId = requestAnimationFrame(tick);
      const features = speech.read();
      this.lastTtsRms = features.rms;
      this.faceHandle.setSpeechAmplitude(features.level, features);
    };
    this.ttsAmpRafId = requestAnimationFrame(tick);
  }

  _stopTtsAmpRaf() {
    if (this.ttsAmpRafId !== null) {
      cancelAnimationFrame(this.ttsAmpRafId);
      this.ttsAmpRafId = null;
    }
    this.lastTtsRms = 0;
    this.faceHandle.setSpeechAmplitude(0);
  }

  // ---- State management -------------------------------------------------

  _setState(next) {
    if (this.state === next) return;
    // Amplituda TTS (osobny RAF) ma zyc TYLKO w SPEAKING. Wychodzac z tego
    // stanu twardo go ubijamy - gwarancja ze zaden RAF nie przezyje konca
    // odpowiedzi (zabezpieczenie przed 100% CPU gdy `onended` nie odpali).
    if (this.state === STATES.SPEAKING && next !== STATES.SPEAKING) {
      this._stopTtsAmpRaf();
    }
    this.state = next;
    this._syncFaceMode();
    this.onStateChange(next);
  }
}

export default AudioPipeline;
