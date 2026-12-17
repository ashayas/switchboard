// Experimental entry; shipping assets continue to use the Go terminal.
import { Host, hostCallbacks } from './host/host';
import { platformCallbacks } from './host/platform';
import type { WasmTerm } from './host/wasm';
const canvas = document.getElementById('root') as HTMLCanvasElement;
const version = new URL(import.meta.url).searchParams.get('v') ?? '';
void (async () => {
  const callbacks = Object.assign(hostCallbacks(canvas, version), platformCallbacks());
  const { default: init, start } = await import('/caution_web_terminal.js');
  await init();
  callbacks.bind(new Host(canvas, start(callbacks) as WasmTerm));
})().catch((e: unknown) => {
  console.error('caution: Rust terminal failed to start:', e);
  const msg = document.createElement('pre');
  msg.style.cssText = 'color:#ddd;font:13px ui-monospace,monospace;padding:24px';
  msg.textContent = `caution: Rust terminal failed to start\n${String(e)}`;
  document.body.replaceChildren(msg);
});
