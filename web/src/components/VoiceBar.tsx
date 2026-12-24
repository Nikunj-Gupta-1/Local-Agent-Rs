import { useCallback, useEffect, useRef, useState } from 'react';
import {
  Mic,
  MicOff,
  Volume2,
  VolumeX,
  Radio,
  Loader2,
  ShieldAlert,
  Send,
  ExternalLink,
} from 'lucide-react';
import { api } from '../api';
import type { VoiceConfig } from '../types';

/**
 * Strip `<think>`, fenced code blocks, and wide tables so voice replies sound natural.
 */
export function cleanForSpeechClient(raw: string): string {
  const withoutThink = raw.replace(/<think>[\s\S]*?(<\/think>|$)/gi, ' ');
  const lines = withoutThink.split('\n');
  const out: string[] = [];
  let inCode = false;
  let inTable = false;
  let tableRows = 0;

  for (const line of lines) {
    const t = line.trim();
    if (t.startsWith('```')) {
      if (!inCode) {
        inCode = true;
        out.push("I've placed the code block in the chat.");
      } else {
        inCode = false;
      }
      continue;
    }
    if (inCode) continue;
    if (t.startsWith('|') && t.endsWith('|') && (t.match(/\|/g) ?? []).length >= 3) {
      tableRows += 1;
      inTable = true;
      continue;
    } else if (inTable) {
      if (tableRows >= 2) out.push("I've put the table in the chat.");
      inTable = false;
      tableRows = 0;
    }
    if (!t || /^[-=]{3,}$/.test(t)) continue;
    const clean = t
      .replace(/^#+\s*/, '')
      .replace(/^>\s*/, '')
      .replace(/^[-*]\s+/, '')
      .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
      .replace(/[*_`]/g, '')
      .trim();
    if (clean) out.push(clean);
  }
  if (inTable && tableRows >= 2) out.push("I've put the table in the chat.");
  return out.join(' ').replace(/\s+/g, ' ').trim();
}

/**
 * Split clean prose into natural sentence chunks for pipelined streaming playback.
 */
export function splitIntoSentences(text: string): string[] {
  const cleaned = cleanForSpeechClient(text);
  if (!cleaned) return [];
  const rawParts = cleaned.match(/[^.!?]+[.!?]+|[^.!?]+$/g) ?? [cleaned];
  const merged: string[] = [];
  for (const part of rawParts) {
    const p = part.trim();
    if (!p) continue;
    if (merged.length > 0 && merged[merged.length - 1].length < 40) {
      merged[merged.length - 1] = `${merged[merged.length - 1]} ${p}`;
    } else {
      merged.push(p);
    }
  }
  return merged;
}

/**
 * Pipelined neural speech queue backed by a pre-unlocked Web Audio `AudioContext`:
 * - Calling `unlock()` synchronously inside a user tap/click unlocks audio playback on
 *   iOS Safari, Android Chrome, macOS Safari, and Windows even after long async LLM turns.
 * - Prefetches Kokoro-82M WAV bytes for sentence N+1 while sentence N plays.
 * - Falls back to browser SpeechSynthesis only if the local voice worker is unreachable.
 */
export class VoicePlayer {
  private queue: Array<{
    text: string;
    promise: Promise<ArrayBuffer | null> | null;
  }> = [];
  private audioCtx: AudioContext | null = null;
  private currentSource: AudioBufferSourceNode | null = null;
  private abortCtrl: AbortController | null = null;
  private playing = false;
  private kokoroSucceededOnce = false;
  private onStateChange: (speaking: boolean) => void;
  private onError: (msg: string | null) => void;
  private voiceCfg: () => VoiceConfig | undefined;

  constructor(
    onStateChange: (speaking: boolean) => void,
    voiceCfg: () => VoiceConfig | undefined,
    onError: (msg: string | null) => void = () => {}
  ) {
    this.onStateChange = onStateChange;
    this.voiceCfg = voiceCfg;
    this.onError = onError;
  }

  /** Must be called synchronously inside a user tap/click handler to unlock iOS/mobile playback. */
  unlock() {
    if (typeof window === 'undefined') return;
    const Ctor =
      window.AudioContext ||
      (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
    if (!Ctor) return;
    if (!this.audioCtx || this.audioCtx.state === 'closed') {
      this.audioCtx = new Ctor();
    }
    if (this.audioCtx.state === 'suspended') {
      void this.audioCtx.resume();
    }
    // Play a 1-sample silent buffer to satisfy iOS Safari gesture unlock
    try {
      const buf = this.audioCtx.createBuffer(1, 1, 22050);
      const src = this.audioCtx.createBufferSource();
      src.buffer = buf;
      src.connect(this.audioCtx.destination);
      src.start(0);
    } catch {
      // ignore
    }
  }

  stop() {
    this.abortCtrl?.abort();
    this.abortCtrl = null;
    if (this.currentSource) {
      try {
        this.currentSource.onended = null;
        this.currentSource.stop();
        this.currentSource.disconnect();
      } catch {
        // already stopped
      }
      this.currentSource = null;
    }
    this.queue = [];
    this.kokoroSucceededOnce = false;
    if (typeof window !== 'undefined' && 'speechSynthesis' in window) {
      window.speechSynthesis.cancel();
    }
    if (this.playing) {
      this.playing = false;
      this.onStateChange(false);
    }
  }

  private startFetch(text: string): Promise<ArrayBuffer | null> {
    if (!this.abortCtrl) this.abortCtrl = new AbortController();
    const signal = this.abortCtrl.signal;
    const cfg = this.voiceCfg();
    if (cfg?.tts_backend === 'browser') {
      return Promise.resolve(null);
    }

    const fetchOnce = () =>
      api
        .voiceSpeak(text, {
          voice: cfg?.tts_voice,
          speed: cfg?.tts_speed,
          signal,
        })
        .then((blob) => blob.arrayBuffer());

    // Retry once on transient local worker hiccup so we never drop or switch voice mid-reply
    return fetchOnce().catch(async (firstErr) => {
      if (firstErr instanceof DOMException && firstErr.name === 'AbortError') {
        return null;
      }
      if (signal.aborted) return null;
      await new Promise((r) => window.setTimeout(r, 250));
      if (signal.aborted) return null;
      return fetchOnce().catch((err) => {
        if (!(err instanceof DOMException && err.name === 'AbortError')) {
          this.onError(
            err instanceof Error ? err.message : 'Local Kokoro TTS request failed'
          );
        }
        return null;
      });
    });
  }

  enqueueText(text: string) {
    const sentences = splitIntoSentences(text).filter((s) => /[a-zA-Z0-9]/.test(s));
    if (!sentences.length) return;
    if (!this.abortCtrl) this.abortCtrl = new AbortController();

    // Queue lazily — NEVER fire 15+ parallel TTS requests at once.
    // `drain()` prefetches at most 1 sentence ahead while the current sentence plays.
    for (const s of sentences) {
      this.queue.push({ text: s, promise: null });
    }
    if (!this.playing) {
      void this.drain();
    } else if (this.queue.length > 0 && !this.queue[0].promise) {
      // Currently playing a sentence; prefetch the very next sentence so playback is seamless
      this.queue[0].promise = this.startFetch(this.queue[0].text);
    }
  }

  private async playArrayBuffer(ab: ArrayBuffer): Promise<boolean> {
    const Ctor =
      window.AudioContext ||
      (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
    if (!Ctor) return false;
    if (!this.audioCtx || this.audioCtx.state === 'closed') {
      this.audioCtx = new Ctor();
    }
    if (this.audioCtx.state === 'suspended') {
      await this.audioCtx.resume().catch(() => {});
    }
    const decoded = await this.audioCtx.decodeAudioData(ab.slice(0));
    if (this.abortCtrl?.signal.aborted) return true;
    await new Promise<void>((resolve) => {
      if (!this.audioCtx) return resolve();
      const src = this.audioCtx.createBufferSource();
      src.buffer = decoded;
      src.connect(this.audioCtx.destination);
      this.currentSource = src;
      src.onended = () => {
        if (this.currentSource === src) this.currentSource = null;
        resolve();
      };
      try {
        src.start(0);
      } catch {
        if (this.currentSource === src) this.currentSource = null;
        resolve();
      }
    });
    return true;
  }

  private async drain() {
    this.playing = true;
    this.kokoroSucceededOnce = false;
    this.onStateChange(true);
    try {
      while (this.queue.length > 0) {
        const next = this.queue.shift()!;
        if (!next.promise) {
          next.promise = this.startFetch(next.text);
        }
        const ab = await next.promise;
        if (this.abortCtrl?.signal.aborted) break;

        // While this sentence plays, prefetch ONLY the single next sentence (max 1 in-flight)
        if (this.queue.length > 0 && !this.queue[0].promise) {
          this.queue[0].promise = this.startFetch(this.queue[0].text);
        }

        if (ab && ab.byteLength > 44) {
          this.kokoroSucceededOnce = true;
          this.onError(null);
          try {
            const ok = await this.playArrayBuffer(ab);
            if (ok) continue;
          } catch {
            // Fall through to HTMLAudio fallback
          }
          const blobUrl = URL.createObjectURL(new Blob([ab], { type: 'audio/wav' }));
          await new Promise<void>((resolve) => {
            const audio = new Audio(blobUrl);
            const done = () => {
              URL.revokeObjectURL(blobUrl);
              resolve();
            };
            audio.onended = done;
            audio.onerror = done;
            audio.play().catch(done);
          });
        } else if (
          // Only fall back to browser SpeechSynthesis if explicitly set to 'browser'
          // OR if Kokoro is completely offline (never switch voice mid-reply!).
          (this.voiceCfg()?.tts_backend === 'browser' || !this.kokoroSucceededOnce) &&
          typeof window !== 'undefined' &&
          'speechSynthesis' in window
        ) {
          await new Promise<void>((resolve) => {
            const u = new SpeechSynthesisUtterance(next.text);
            u.rate = this.voiceCfg()?.tts_speed ?? 1.0;
            u.onend = () => resolve();
            u.onerror = () => resolve();
            window.speechSynthesis.speak(u);
          });
        }
      }
    } finally {
      this.playing = false;
      this.kokoroSucceededOnce = false;
      this.onStateChange(false);
    }
  }
}

export interface VoiceControllerState {
  recording: boolean;
  transcribing: boolean;
  micLevel: number;
  error: string | null;
  clearError: () => void;
  startRecording: () => Promise<void>;
  stopRecording: () => void;
}

export function useVoiceRecorder({
  voiceCfg,
  isStreaming,
  speaking,
  handsFree,
  onUnlockAudio,
  onStopSpeaking,
  onTranscriptReady,
  magicDnsHttpsUrl,
}: {
  voiceCfg?: VoiceConfig;
  isStreaming: boolean;
  speaking: boolean;
  handsFree: boolean;
  onUnlockAudio: () => void;
  onStopSpeaking: () => void;
  onTranscriptReady: (text: string, autoSend: boolean) => void;
  magicDnsHttpsUrl?: string | null;
}): VoiceControllerState {
  const [recording, setRecording] = useState(false);
  const [transcribing, setTranscribing] = useState(false);
  const [micLevel, setMicLevel] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const recorderRef = useRef<MediaRecorder | null>(null);
  const chunksRef = useRef<Blob[]>([]);
  const silenceTimerRef = useRef<number | null>(null);
  const meterCtxRef = useRef<AudioContext | null>(null);
  const prevBusyRef = useRef(false);
  const handsFreeRef = useRef(handsFree);
  handsFreeRef.current = handsFree;

  const stopRecording = useCallback(() => {
    if (silenceTimerRef.current) {
      window.clearInterval(silenceTimerRef.current);
      silenceTimerRef.current = null;
    }
    if (meterCtxRef.current) {
      void meterCtxRef.current.close();
      meterCtxRef.current = null;
    }
    setMicLevel(0);
    const rec = recorderRef.current;
    if (rec && rec.state !== 'inactive') {
      rec.stop();
    }
    setRecording(false);
  }, []);

  useEffect(() => {
    return () => {
      stopRecording();
    };
  }, [stopRecording]);

  const startRecording = useCallback(async () => {
    setError(null);
    onUnlockAudio();
    if (speaking) onStopSpeaking();

    if (!window.isSecureContext || !navigator.mediaDevices?.getUserMedia) {
      setError(
        magicDnsHttpsUrl
          ? `Microphone requires HTTPS on remote devices. Open ${magicDnsHttpsUrl} instead of plain http://.`
          : 'Microphone requires HTTPS or localhost. Open your Tailscale HTTPS URL to use Voice.'
      );
      return;
    }

    if (recorderRef.current && recorderRef.current.state !== 'inactive') {
      return;
    }

    try {
      const stream = await navigator.mediaDevices.getUserMedia({
        audio: {
          echoCancellation: true,
          noiseSuppression: true,
          autoGainControl: true,
        },
      });
      const preferredTypes = [
        'audio/webm;codecs=opus',
        'audio/webm',
        'audio/mp4',
        'audio/ogg;codecs=opus',
      ];
      const mime =
        typeof MediaRecorder !== 'undefined' && MediaRecorder.isTypeSupported
          ? preferredTypes.find((t) => MediaRecorder.isTypeSupported(t)) || ''
          : '';
      const rec = mime ? new MediaRecorder(stream, { mimeType: mime }) : new MediaRecorder(stream);
      chunksRef.current = [];
      rec.ondataavailable = (ev) => {
        if (ev.data.size > 0) chunksRef.current.push(ev.data);
      };
      rec.onstop = async () => {
        stream.getTracks().forEach((t) => t.stop());
        const blob = new Blob(chunksRef.current, { type: mime || 'audio/webm' });
        chunksRef.current = [];
        if (blob.size < 600) {
          return;
        }
        setTranscribing(true);
        try {
          const ext = blob.type.includes('mp4') ? 'm4a' : 'webm';
          const res = await api.voiceTranscribe(blob, `voice.${ext}`);
          if (res.text.trim()) {
            onTranscriptReady(res.text.trim(), handsFreeRef.current);
          } else if (handsFreeRef.current) {
            setError('Heard silence — tap Mic or speak a bit louder.');
          }
        } catch (e) {
          setError(e instanceof Error ? e.message : 'Transcription failed');
        } finally {
          setTranscribing(false);
        }
      };

      recorderRef.current = rec;
      rec.start(250);
      setRecording(true);

      // Live audio level meter + silence auto-send in Hands-Free mode
      const AudioCtx =
        window.AudioContext ||
        (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
      if (AudioCtx) {
        const ctx = new AudioCtx();
        meterCtxRef.current = ctx;
        const src = ctx.createMediaStreamSource(stream);
        const analyser = ctx.createAnalyser();
        analyser.fftSize = 1024;
        src.connect(analyser);
        const data = new Uint8Array(analyser.fftSize);
        let heardSpeech = false;
        let silentSince = Date.now();
        const thresholdMs = voiceCfg?.hands_free_silence_ms ?? 1500;
        silenceTimerRef.current = window.setInterval(() => {
          analyser.getByteTimeDomainData(data);
          let sum = 0;
          for (let i = 0; i < data.length; i += 1) {
            const v = (data[i] - 128) / 128;
            sum += v * v;
          }
          const rms = Math.sqrt(sum / data.length);
          setMicLevel(Math.min(1, rms * 10));
          if (handsFreeRef.current) {
            if (rms > 0.012) {
              heardSpeech = true;
              silentSince = Date.now();
            } else if (heardSpeech && Date.now() - silentSince >= thresholdMs) {
              stopRecording();
            }
          }
        }, 120);
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Microphone permission denied');
      setRecording(false);
    }
  }, [
    onUnlockAudio,
    speaking,
    onStopSpeaking,
    magicDnsHttpsUrl,
    voiceCfg,
    onTranscriptReady,
    stopRecording,
  ]);

  // Auto-resume listening in Hands-Free mode once agent finishes streaming + speaking!
  useEffect(() => {
    const busy = isStreaming || speaking || transcribing;
    if (prevBusyRef.current && !busy && handsFree && !recording) {
      const t = window.setTimeout(() => {
        if (handsFreeRef.current) {
          void startRecording();
        }
      }, 450);
      prevBusyRef.current = busy;
      return () => window.clearTimeout(t);
    }
    prevBusyRef.current = busy;
  }, [isStreaming, speaking, transcribing, handsFree, recording, startRecording]);

  return {
    recording,
    transcribing,
    micLevel,
    error,
    clearError: () => setError(null),
    startRecording,
    stopRecording,
  };
}

export function VoiceButtons({
  voice,
  isStreaming,
  speaking,
  handsFree,
  onToggleHandsFree,
  onStopSpeaking,
}: {
  voice: VoiceControllerState;
  isStreaming: boolean;
  speaking: boolean;
  handsFree: boolean;
  onToggleHandsFree: () => void;
  onStopSpeaking: () => void;
}) {
  return (
    <div className="flex items-center gap-1 shrink-0">
      <button
        type="button"
        disabled={voice.transcribing || (isStreaming && !speaking)}
        onClick={() => (voice.recording ? voice.stopRecording() : void voice.startRecording())}
        className={`h-10 w-10 rounded-xl flex items-center justify-center transition cursor-pointer shrink-0 ${
          voice.recording
            ? 'bg-rose-600 text-white animate-pulse'
            : 'bg-slate-100 dark:bg-slate-800 hover:bg-slate-200 dark:hover:bg-slate-700 text-slate-700 dark:text-slate-200'
        }`}
        title={voice.recording ? 'Stop & transcribe now' : 'Tap-to-Talk microphone'}
      >
        {voice.transcribing ? (
          <Loader2 className="w-4 h-4 animate-spin text-indigo-500" />
        ) : voice.recording ? (
          <MicOff className="w-4 h-4" />
        ) : (
          <Mic className="w-4 h-4" />
        )}
      </button>

      <button
        type="button"
        onClick={onToggleHandsFree}
        className={`h-10 px-2.5 rounded-xl text-[11px] font-semibold flex items-center gap-1 transition cursor-pointer shrink-0 ${
          handsFree
            ? 'bg-emerald-600 text-white shadow-xs'
            : 'bg-slate-100 dark:bg-slate-800 text-slate-600 dark:text-slate-300 hover:bg-slate-200 dark:hover:bg-slate-700'
        }`}
        title="Live Hands-Free Voice Chat (auto-listens, auto-sends on silence, speaks replies aloud)"
      >
        <Radio className={`w-3.5 h-3.5 ${handsFree ? 'animate-pulse' : ''}`} />
        <span className="hidden sm:inline">{handsFree ? 'Live ON' : 'Voice'}</span>
      </button>

      {speaking && (
        <button
          type="button"
          onClick={onStopSpeaking}
          className="h-10 px-2.5 rounded-xl bg-amber-500/15 border border-amber-500/40 text-amber-600 dark:text-amber-300 text-xs font-medium flex items-center gap-1 cursor-pointer shrink-0"
          title="Stop speaking"
        >
          <VolumeX className="w-3.5 h-3.5" />
          <span className="hidden sm:inline">Mute</span>
        </button>
      )}
    </div>
  );
}

/**
 * Full-width status & error banner rendered cleanly ABOVE the composer whenever
 * Live Voice is active, recording, transcribing, speaking, or reporting an HTTPS/mic error.
 */
export function VoiceStatusBanner({
  voice,
  handsFree,
  isStreaming,
  speaking,
  onStopSpeaking,
  onStopHandsFree,
  magicDnsHttpsUrl,
}: {
  voice: VoiceControllerState;
  handsFree: boolean;
  isStreaming: boolean;
  speaking: boolean;
  onStopSpeaking: () => void;
  onStopHandsFree: () => void;
  magicDnsHttpsUrl?: string | null;
}) {
  const showActive = handsFree || voice.recording || voice.transcribing || speaking;
  const isInsecureRemote = !window.isSecureContext;

  if (!showActive && !voice.error) return null;

  return (
    <div className="space-y-1.5">
      {showActive && (
        <div className="rounded-xl border border-emerald-500/35 bg-emerald-500/10 px-3 py-2 flex items-center justify-between gap-2 text-xs">
          <div className="flex items-center gap-2.5 min-w-0">
            <span
              className={`w-2.5 h-2.5 rounded-full shrink-0 ${
                voice.recording
                  ? 'bg-rose-500 animate-ping'
                  : voice.transcribing || isStreaming
                    ? 'bg-sky-400 animate-pulse'
                    : speaking
                      ? 'bg-emerald-400 animate-pulse'
                      : 'bg-emerald-500'
              }`}
            />
            <span className="font-medium text-emerald-800 dark:text-emerald-200 truncate">
              {voice.recording
                ? handsFree
                  ? 'Listening… speak now (auto-sends on pause)'
                  : 'Recording… tap Send Now when finished'
                : voice.transcribing
                  ? 'Transcribing speech (local Whisper)…'
                  : speaking
                    ? 'Speaking reply (Kokoro-82M)…'
                    : isStreaming
                      ? 'Thinking…'
                      : 'Live Voice ready — tap Mic to speak'}
            </span>
            {voice.recording && (
              <div className="hidden sm:flex items-center gap-0.5 h-4">
                {[0.15, 0.3, 0.5, 0.7, 0.9].map((t) => (
                  <span
                    key={t}
                    className={`w-1 rounded-full transition-all ${
                      voice.micLevel >= t ? 'bg-rose-500 h-4' : 'bg-slate-400/40 h-1.5'
                    }`}
                  />
                ))}
              </div>
            )}
          </div>
          <div className="flex items-center gap-1.5 shrink-0">
            {voice.recording && (
              <button
                type="button"
                onClick={voice.stopRecording}
                className="px-2.5 py-1 rounded-lg bg-indigo-600 hover:bg-indigo-500 text-white text-[11px] font-semibold inline-flex items-center gap-1 cursor-pointer"
              >
                <Send className="w-3 h-3" />
                Send Now
              </button>
            )}
            {speaking && (
              <button
                type="button"
                onClick={() => {
                  onStopSpeaking();
                  if (handsFree) void voice.startRecording();
                }}
                className="px-2.5 py-1 rounded-lg bg-amber-600 hover:bg-amber-500 text-white text-[11px] font-semibold cursor-pointer"
              >
                Interrupt
              </button>
            )}
            {handsFree && (
              <button
                type="button"
                onClick={onStopHandsFree}
                className="px-2 py-1 rounded-lg border border-emerald-500/40 text-emerald-800 dark:text-emerald-200 text-[11px] cursor-pointer"
              >
                End Voice
              </button>
            )}
          </div>
        </div>
      )}

      {voice.error && (
        <div className="rounded-xl border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-amber-800 dark:text-amber-200 flex items-center justify-between gap-2 flex-wrap">
          <div className="flex items-start gap-1.5 min-w-0">
            <ShieldAlert className="w-4 h-4 shrink-0 mt-0.5" />
            <span>{voice.error}</span>
          </div>
          <div className="flex items-center gap-2 shrink-0">
            {isInsecureRemote && magicDnsHttpsUrl && (
              <a
                href={magicDnsHttpsUrl}
                className="px-2.5 py-1 rounded-lg bg-indigo-600 hover:bg-indigo-500 text-white text-[11px] font-semibold inline-flex items-center gap-1"
              >
                Open HTTPS <ExternalLink className="w-3 h-3" />
              </a>
            )}
            <button
              type="button"
              onClick={voice.clearError}
              className="text-[11px] underline opacity-80 hover:opacity-100 cursor-pointer"
            >
              Dismiss
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

export function SpeakMessageButton({
  text,
  onSpeak,
}: {
  text: string;
  onSpeak: (text: string) => void;
}) {
  return (
    <button
      type="button"
      onClick={() => onSpeak(text)}
      className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md text-[11px] text-slate-400 hover:text-indigo-500 hover:bg-indigo-500/10 transition cursor-pointer"
      title="Read aloud via local Kokoro-82M voice"
    >
      <Volume2 className="w-3.5 h-3.5" />
      <span>Speak</span>
    </button>
  );
}
