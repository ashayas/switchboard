import '../vendor/wasm_exec.js';
import type { PlatformCallbacks } from './platform';

export interface WasmTerm {
  paint(w: number, h: number, devW: number, devH: number, time: number): [number, number, number];
  tickIn(): number;
  tick(): void;
  pointerDown(x: number, y: number): void;
  pointerMove(x: number, y: number): void;
  pointerUp(x: number, y: number): void;
  rightDown(x: number, y: number): boolean;
  rightUp(x: number, y: number): void;
  contextClick(x: number, y: number): void;
  aux(button: number): void;
  wheel(x: number, y: number, dx: number, dy: number): void;
  keyDown(name: string, meta: boolean, ctrl: boolean, shift: boolean, alt: boolean, text: string): boolean;
  textSync(value: string, selStart: number, selEnd: number, typed: boolean): void;
  textState(): [string, number, number, boolean, string, number, number, number, number] | null;
  blur(): void;
  semantics(): string;
  activate(id: number, row: number): void;
  fullscreen(on: boolean): void;
  reduceMotion(on: boolean): void;
  focus(focused: boolean): void;
  fileDrag(over: boolean): void;
  fileDropCap(): number;
  fileDrop(x: number, y: number, files: { name: string; type: string; data: Uint8Array }[]): void;
}

export const FRAME_DAMAGE = 2;
export const FRAME_PARTIAL = 3;

export interface HostCallbacks {
  gl: WebGL2RenderingContext;
  url: string;
  sid: string | null;
  viewSize(): [number, number];
  invalidate(): void;
  setCursor(name: string): void;
  setTitle(title: string): void;
  setCookie(raw: string): void;
  writeClipboard(text: string): void;
  saveFile(name: string, data: Uint8Array): void;
  preloadSound(src: string): void;
  play(src: string, loop: boolean): void;
  stop(src: string): void;
  mounted(sid: string): void;
  bundle(hash: string): void;
}

declare global {
  var __cautionHost: (HostCallbacks & PlatformCallbacks) | undefined;
  var __cautionTerm: WasmTerm | undefined;
}

export async function loadTerminal(url: string, host: HostCallbacks & PlatformCallbacks): Promise<WasmTerm> {
  globalThis.__cautionHost = host;
  const go = new Go();
  const resp = await fetch(url);
  if (!resp.ok) throw new Error(`${url}: ${resp.status}`);
  let inst: WebAssembly.Instance;
  try {
    ({ instance: inst } = await WebAssembly.instantiateStreaming(resp, go.importObject));
  } catch {
    const buf = await (await fetch(url)).arrayBuffer();
    ({ instance: inst } = await WebAssembly.instantiate(buf, go.importObject));
  }
  void go.run(inst);
  for (let i = 0; i < 200 && !globalThis.__cautionTerm; i++) {
    await new Promise((r) => setTimeout(r, 5));
  }
  const term = globalThis.__cautionTerm;
  if (!term) throw new Error('terminal did not start');
  return term;
}
