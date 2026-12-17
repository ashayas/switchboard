import { Host, hostCallbacks } from './host/host';
import { platformCallbacks } from './host/platform';
import { loadTerminal } from './host/wasm';

const canvas = document.getElementById('root') as HTMLCanvasElement;
const version = new URL(import.meta.url).searchParams.get('v') ?? '';

void (async () => {
  const callbacks = Object.assign(hostCallbacks(canvas, version), platformCallbacks());
  const wasm = await loadTerminal(version ? `/term.wasm?v=${version}` : '/term.wasm', callbacks);
  callbacks.bind(new Host(canvas, wasm));
})().catch((e: unknown) => {
  console.error('caution: terminal failed to start:', e);
  const msg = document.createElement('pre');
  msg.style.cssText = 'color:#ddd;font:13px ui-monospace,monospace;padding:24px';
  msg.textContent = `caution: terminal failed to start\n${String(e)}`;
  document.body.replaceChildren(msg);
});
