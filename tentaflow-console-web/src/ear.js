// =============================================================================
// File: tentaflow-console-web/src/ear.js
// Purpose: Brings what the microphone hears out of the thread where a browser
//          makes sound, 1024 samples at a time (see audio.rs). It goes on with
//          silence when the microphone is gone: the conversation takes its time
//          from these pieces.
// =============================================================================
const PIECE = 1024;

class Ear extends AudioWorkletProcessor {
  piece = new Float32Array(PIECE);
  many = 0;

  process([[heard]]) {
    if (heard) this.piece.set(heard, this.many);
    this.many += 128;
    if (this.many >= PIECE) {
      this.port.postMessage(this.piece, [this.piece.buffer]);
      this.piece = new Float32Array(PIECE);
      this.many = 0;
    }
    return true;
  }
}
registerProcessor('ear', Ear);
