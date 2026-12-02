// Papyrus — dictation capture worklet (issue #317, DET-PAP-155).
// Served at /dictation-worklet.js, embedded in the binary via include_str!,
// loaded into the page's AudioWorklet at the microphone press.
//
// One job: turn the audio thread's render quanta into 100 ms mono frames
// and post them to the main thread, which relays them to the loopback
// WebSocket. Multi-channel input is averaged to mono; the remainder is
// carried so no sample is dropped. All numbers are at the context's rate —
// the true rate is declared to the server, which owns any conversion
// (DET-PAP-154).
class PapyrusDictationCapture extends AudioWorkletProcessor {
  constructor() {
    super();
    // 100 ms at the context rate (sampleRate is a worklet-scope global).
    this.frameSamples = Math.max(1, Math.round(sampleRate / 10));
    this.buffer = new Float32Array(this.frameSamples);
    this.filled = 0;
  }

  process(inputs) {
    const input = inputs[0];
    if (!input || input.length === 0 || !input[0]) return true;
    const channels = input.length;
    const length = input[0].length;
    for (let i = 0; i < length; i += 1) {
      let sample = 0;
      for (let c = 0; c < channels; c += 1) sample += input[c][i];
      this.buffer[this.filled] = sample / channels;
      this.filled += 1;
      if (this.filled === this.frameSamples) {
        // Transfer the frame; allocate the next one fresh.
        const frame = this.buffer;
        this.port.postMessage(frame, [frame.buffer]);
        this.buffer = new Float32Array(this.frameSamples);
        this.filled = 0;
      }
    }
    return true;
  }
}

registerProcessor('papyrus-dictation', PapyrusDictationCapture);
