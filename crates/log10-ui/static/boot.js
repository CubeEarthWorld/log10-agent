// The page's only hand-written JS: the shell pipe (wry IPC) and the viewport size. scripts/build-ui.ps1
// bundles it with wasm-bindgen's glue into dist/boot.js.
import init, { log10_recv, log10_resize } from '../dist/log10-ui.js';

const host = window.ipc;
let saveTimer = 0;
let lastSave = '';
window.log10_post = s => {
  if (!host) return;
  // Saves (layout, drafts) are debounced: the latest one wins after 400 ms of quiet.
  if (s.startsWith('{"t":"save"')) {
    lastSave = s;
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => host.postMessage(lastSave), 400);
  } else {
    host.postMessage(s);
  }
};
window.log10_stamp = () => Date.now().toString(36) + Math.floor(Math.random() * 1e9).toString(36);
window.log10_recv = s => log10_recv(s);

await init();
const size = () => log10_resize(innerWidth, innerHeight);
addEventListener('resize', size);
size();
if (!host) {
  // A plain browser: no pipe to a Host yet (a WebSocket transport replaces the IPC there).
  log10_recv(JSON.stringify([{ t: 'link', link: { s: 'down', reason: 'ブラウザには Host への管がまだありません' } }]));
}
