import { SoundStore } from '../audio';
import { attachFileDrop } from './filedrop';
import { Funnel } from './funnel';
import { attachInput } from './input';
import { SemanticsMirror } from './semantics';
import { FRAME_DAMAGE, FRAME_PARTIAL, HostCallbacks, WasmTerm } from './wasm';

const CURSORS: Record<string, string> = {
  '': 'default',
  pointer: 'pointer',
  text: 'text',
  'col-resize': 'col-resize',
  'row-resize': 'row-resize',
};

interface ProbeState {
  frames: number;
  mounted: boolean;
  damaged?: number;
  partials?: number;
}

declare global {
  var __caution: ProbeState | undefined;
}

function probe(): ProbeState {
  return (globalThis.__caution ??= { frames: 0, mounted: false });
}

export class Host {
  maxFps = 0;

  private funnel: Funnel;
  private semantics: SemanticsMirror;
  private scheduled = false;
  private frames = 0;
  private tickTimer: ReturnType<typeof setTimeout> | null = null;
  private animTimer: ReturnType<typeof setTimeout> | null = null;

  constructor(
    private canvas: HTMLCanvasElement,
    private term: WasmTerm,
  ) {
    this.funnel = new Funnel(canvas, term);
    this.semantics = new SemanticsMirror(canvas, term, () => this.funnel.isActive);
    attachInput(canvas, term, {
      funnelActive: () => this.funnel.isActive,
      afterInput: () => this.funnel.sync(),
    });
    attachFileDrop(canvas, term);
    document.addEventListener('fullscreenchange', () => term.fullscreen(document.fullscreenElement != null));
    const motion = matchMedia('(prefers-reduced-motion: reduce)');
    term.reduceMotion(motion.matches);
    motion.addEventListener('change', (e) => term.reduceMotion(e.matches));
    const focus = () => term.focus(document.hasFocus() && document.visibilityState === 'visible');
    window.addEventListener('focus', focus);
    window.addEventListener('blur', focus);
    document.addEventListener('visibilitychange', focus);
    focus();
    new ResizeObserver(() => this.invalidate()).observe(canvas);
    // ResizeObserver doesn't fire when only the pixel ratio changes, as on browser zoom or a move to another monitor
    window.addEventListener('resize', () => this.invalidate());
    const fps = Number(new URLSearchParams(location.search).get('fps'));
    if (Number.isFinite(fps) && fps > 0) this.maxFps = fps;
    this.invalidate();
  }

  invalidate(): void {
    if (this.scheduled) return;
    this.scheduled = true;
    requestAnimationFrame(() => this.paint());
  }

  private paint(): void {
    this.scheduled = false;
    const canvas = this.canvas;
    const dpr = window.devicePixelRatio || 1;
    const lw = canvas.clientWidth;
    const lh = canvas.clientHeight;
    const dw = Math.max(1, Math.round(lw * dpr));
    const dh = Math.max(1, Math.round(lh * dpr));
    if (canvas.width !== dw || canvas.height !== dh) {
      canvas.width = dw;
      canvas.height = dh;
    }
    const t0 = performance.now();
    const [animating, kind, everyMs] = this.term.paint(lw, lh, dw, dh, t0 / 1000);
    const c = probe();
    c.frames = ++this.frames;
    if (kind === FRAME_DAMAGE) c.damaged = (c.damaged ?? 0) + 1;
    if (kind === FRAME_PARTIAL) c.partials = (c.partials ?? 0) + 1;
    this.scheduleTick();
    this.funnel.sync();
    this.semantics.schedule();
    if (!animating) return;
    const every = Math.max(this.maxFps > 0 ? 1000 / this.maxFps : 0, everyMs);
    if (every > 0) {
      if (this.animTimer == null) {
        const wait = Math.max(0, every - (performance.now() - t0));
        this.animTimer = setTimeout(() => {
          this.animTimer = null;
          this.invalidate();
        }, wait);
      }
    } else {
      this.invalidate();
    }
  }

  private scheduleTick(): void {
    if (this.tickTimer != null) {
      clearTimeout(this.tickTimer);
      this.tickTimer = null;
    }
    const ms = this.term.tickIn();
    if (ms <= 0) return;
    this.tickTimer = setTimeout(() => {
      this.tickTimer = null;
      this.term.tick();
      this.invalidate();
    }, ms);
  }
}

export function hostCallbacks(
  canvas: HTMLCanvasElement,
  version: string,
): HostCallbacks & { bind(host: Host): void } {
  const gl = canvas.getContext('webgl2', {
    alpha: false,
    antialias: false,
    depth: false,
    stencil: false,
    premultipliedAlpha: true,
  });
  if (!gl) throw new Error('WebGL2 unavailable');
  // without preventDefault the browser never restores the context
  canvas.addEventListener('webglcontextlost', (e) => e.preventDefault());
  canvas.addEventListener('webglcontextrestored', () => host?.invalidate());
  const proto = location.protocol === 'https:' ? 'wss' : 'ws';
  const sounds = new SoundStore();
  let host: Host | null = null;
  let pendingInvalidate = false;
  let lastCursor = '';
  return {
    gl,
    url: `${proto}://${location.host}/ws`,
    sid: sessionStorage.getItem('caution:sid'),
    bind(h) {
      host = h;
      if (pendingInvalidate) h.invalidate();
    },
    viewSize: () => [canvas.clientWidth, canvas.clientHeight],
    invalidate() {
      if (host) host.invalidate();
      else pendingInvalidate = true;
    },
    setCursor(name) {
      if (name === lastCursor) return;
      lastCursor = name;
      canvas.style.cursor = CURSORS[name] ?? 'default';
    },
    setTitle(title) {
      document.title = title;
    },
    setCookie(raw) {
      document.cookie = raw;
    },
    writeClipboard(text) {
      void navigator.clipboard.writeText(text).catch(() => {});
    },
    saveFile(name, data) {
      const url = URL.createObjectURL(new Blob([new Uint8Array(data)]));
      const a = document.createElement('a');
      a.href = url;
      a.download = name;
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 60_000);
    },
    preloadSound: (src) => sounds.preload(src),
    play: (src, loop) => sounds.play(src, loop),
    stop: (src) => sounds.stop(src || undefined),
    mounted(sid) {
      if (sid) sessionStorage.setItem('caution:sid', sid);
      probe().mounted = true;
    },
    bundle(hash) {
      // a page that still references the old hash after reloading would loop
      if (!version || hash === version || sessionStorage.getItem('caution:reloaded') === hash) return;
      sessionStorage.setItem('caution:reloaded', hash);
      location.reload();
    },
  };
}
