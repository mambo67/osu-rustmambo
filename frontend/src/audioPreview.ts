import { beatmapPreviewUrl } from "./utils";

/**
 * Central beatmap audio-preview controller: a single shared
 * `HTMLAudioElement`, so starting one preview always stops the previous
 * one, and toggling the playing set stops it. Playback failures (autoplay
 * policy, missing preview file, jsdom/test environments without real audio)
 * are swallowed and simply clear the playing state.
 */

export interface PreviewState {
  setId: number | null;
  playing: boolean;
}

let audio: HTMLAudioElement | null = null;
let state: PreviewState = { setId: null, playing: false };
const listeners = new Set<(state: PreviewState) => void>();

function emit() {
  for (const listener of listeners) listener(state);
}

function setState(next: PreviewState) {
  state = next;
  emit();
}

function ensureAudio(): HTMLAudioElement | null {
  if (audio) return audio;
  try {
    if (typeof Audio === "undefined") return null;
    audio = new Audio();
  } catch {
    return null;
  }
  audio.volume = 0.35;
  audio.preload = "none";
  const clear = () => setState({ setId: null, playing: false });
  audio.addEventListener("ended", clear);
  audio.addEventListener("error", clear);
  return audio;
}

export function getPreviewState(): PreviewState {
  return state;
}

export function subscribePreview(
  listener: (state: PreviewState) => void,
): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function stopPreview() {
  try {
    audio?.pause();
  } catch {
    // Ignore environments where pause() is not implemented.
  }
  if (state.playing || state.setId !== null) {
    setState({ setId: null, playing: false });
  }
}

/** Plays the set's preview, or stops it when it is already playing. */
export function togglePreview(setId: number) {
  if (state.playing && state.setId === setId) {
    stopPreview();
    return;
  }
  const url = beatmapPreviewUrl(setId);
  const element = url ? ensureAudio() : null;
  if (!url || !element) {
    setState({ setId: null, playing: false });
    return;
  }
  try {
    element.pause();
    element.src = url;
    element.volume = 0.35;
    setState({ setId, playing: true });
    const result = element.play() as Promise<void> | undefined;
    if (result && typeof result.catch === "function") {
      result.catch(() => {
        if (state.setId === setId) setState({ setId: null, playing: false });
      });
    }
  } catch {
    setState({ setId: null, playing: false });
  }
}
