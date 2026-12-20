/** Records the microphone and hands back 16 kHz 16-bit PCM for transcription. */
export class Recorder {
  private stream: MediaStream | null = null;
  private context: AudioContext | null = null;
  private processor: ScriptProcessorNode | null = null;
  private chunks: Float32Array[] = [];

  get recording(): boolean {
    return this.stream !== null;
  }

  async start(): Promise<void> {
    this.stream = await navigator.mediaDevices.getUserMedia({
      audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true },
    });
    this.context = new AudioContext();
    const source = this.context.createMediaStreamSource(this.stream);
    // ScriptProcessorNode is deprecated but works everywhere (WebView2,
    // WebKitGTK, WKWebView, Android WebView) with no extra module file.
    this.processor = this.context.createScriptProcessor(4096, 1, 1);
    this.chunks = [];
    this.processor.onaudioprocess = (e) =>
      this.chunks.push(new Float32Array(e.inputBuffer.getChannelData(0)));
    source.connect(this.processor);
    this.processor.connect(this.context.destination);
  }

  /** Stop and return what was recorded as 16 kHz PCM. */
  async stop(): Promise<Uint8Array> {
    const rate = this.context?.sampleRate ?? 16000;
    const chunks = this.chunks;
    await this.release();
    return toPcm16(concat(chunks), rate, 16000);
  }

  /** Stop and throw the recording away. */
  async cancel(): Promise<void> {
    await this.release();
  }

  private async release(): Promise<void> {
    this.processor?.disconnect();
    this.stream?.getTracks().forEach((t) => t.stop());
    const context = this.context;
    this.stream = this.context = this.processor = null;
    this.chunks = [];
    await context?.close();
  }
}

function concat(chunks: Float32Array[]): Float32Array {
  const out = new Float32Array(chunks.reduce((n, c) => n + c.length, 0));
  let at = 0;
  for (const chunk of chunks) {
    out.set(chunk, at);
    at += chunk.length;
  }
  return out;
}

/** Resample (linearly) to `to` Hz and convert to little-endian 16-bit PCM. */
function toPcm16(samples: Float32Array, from: number, to: number): Uint8Array {
  const ratio = from / to;
  const length = Math.floor(samples.length / ratio);
  const out = new DataView(new ArrayBuffer(length * 2));
  for (let i = 0; i < length; i++) {
    const pos = i * ratio;
    const j = Math.floor(pos);
    const next = samples[Math.min(j + 1, samples.length - 1)];
    const v = samples[j] + (next - samples[j]) * (pos - j);
    out.setInt16(i * 2, Math.max(-1, Math.min(1, v)) * 0x7fff, true);
  }
  return new Uint8Array(out.buffer);
}
