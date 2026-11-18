// The page's only hand-written JS: the shell pipe (wry IPC) and the viewport size. scripts/build-ui.ps1
// bundles it with wasm-bindgen's glue into dist/boot.js.
import init, { log10_recv, log10_resize } from '../dist/log10-ui.js';

const host = window.ipc;
let ws = null;
const pending = [];
let saveTimer = 0;
let lastSave = '';

function sendRaw(s) {
  if (host) {
    host.postMessage(s);
  } else if (ws && ws.readyState === WebSocket.OPEN) {
    ws.send(s);
  } else {
    pending.push(s);
  }
}

window.log10_post = s => {
  // Saves (layout, drafts) are debounced: the latest one wins after 400 ms of quiet.
  if (s.startsWith('{"t":"save"')) {
    lastSave = s;
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => sendRaw(lastSave), 400);
  } else {
    sendRaw(s);
  }
};
window.log10_stamp = () => Date.now().toString(36) + Math.floor(Math.random() * 1e9).toString(36);
window.log10_recv = s => log10_recv(s);

await init();
const size = () => log10_resize(innerWidth, innerHeight);
addEventListener('resize', size);
size();
if (!host) {
  const proto = location.protocol === 'https:' ? 'wss://' : 'ws://';
  const connect = () => {
    ws = new WebSocket(proto + location.host + '/ws');
    ws.onopen = () => {
      while (pending.length) ws.send(pending.shift());
    };
    ws.onmessage = e => {
      if (typeof e.data === 'string') log10_recv(e.data);
    };
    ws.onclose = () => {
      log10_recv(JSON.stringify([{ t: 'link', link: { s: 'down', reason: 'ブラウザの接続が切れました。再接続中…' } }]));
      setTimeout(connect, 1500);
    };
  };
  connect();
}
