// ============ File: pcm-collector.js - Deliver microphone samples to the capture pipeline. ============
class PcmCollectorProcessor extends AudioWorkletProcessor {
  process(inputs) {
    const input = inputs[0];
    if (input && input[0]) {
      // Copy - the process() buffer is reused; postMessage structured-clones,
      // so slice() avoids a race with the next frame.
      this.port.postMessage(input[0].slice(0));
    }
    return true;
  }
}
registerProcessor('pcm-collector', PcmCollectorProcessor);
