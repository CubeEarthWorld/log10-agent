// Variant A boot: the only JS besides wasm-bindgen's glue and the shared harness.
// build-a.ps1 bundles this with wasm-bindgen's glue (and its snippets) into one file with esbuild.
import init, { g0_recv, g0_fake_start, g0_fake_tick } from '../dist/g0-web.js';

const host = window.ipc; // wry's pipe; absent in a plain browser
window.g0post = s => host ? host.postMessage(s) : console.debug('up', s);
window.g0recv = s => g0_recv(s);
window.g0loaded = bench => {
  g0paint(at => g0post(JSON.stringify({ t: 'Painted', at })));
  if (bench) setTimeout(() => g0bench(r => {
    g0post(JSON.stringify({ t: 'Bench', ...r }));
    g0probe(p => g0post(JSON.stringify({ t: 'Probe', ...p })));
  }), 1000);
};
await init();
if (!host) { g0_fake_start(); setInterval(g0_fake_tick, 50); }
