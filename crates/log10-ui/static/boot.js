// The page's only hand-written JS: the shell pipe (wry IPC) and the viewport size. scripts/build-ui.ps1
// bundles it with wasm-bindgen's glue into dist/boot.js.
import init, { log10_recv, log10_resize } from '../dist/log10-ui.js';

const host = window.ipc;
let ws = null;
const pending = [];
let saveTimer = 0;
let lastSave = '';

// The browser server's launch token comes in the URL's fragment, which browsers never send. It
// moves to this tab's sessionStorage: reloads keep working, and the address bar does not show it.
const TOKEN = /^#[0-9a-f]{64}$/;
const KEY = 'log10-token';
let token = '';
if (!host) {
  if (TOKEN.test(location.hash)) {
    token = location.hash.slice(1);
    history.replaceState(null, '', location.pathname + location.search);
    // Storage may be blocked: then only a reload needs the URL again.
    try { sessionStorage.setItem(KEY, token); } catch {}
  } else {
    try { token = sessionStorage.getItem(KEY) ?? ''; } catch {}
  }
  // A new URL pasted into this tab changes only the fragment, which does not load the page.
  addEventListener('hashchange', () => TOKEN.test(location.hash) && location.reload());
}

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
let lastW = 0;
let lastH = 0;
let resizeRaf = 0;
const flushSize = () => {
  resizeRaf = 0;
  const w = innerWidth;
  const h = innerHeight;
  if (w === lastW && h === lastH) return;
  lastW = w;
  lastH = h;
  log10_resize(w, h);
};
addEventListener('resize', () => {
  if (!resizeRaf) resizeRaf = requestAnimationFrame(flushSize);
});
flushSize();
if (!host) {
  const proto = location.protocol === 'https:' ? 'wss://' : 'ws://';
  const down = reason => log10_recv(JSON.stringify([{ t: 'link', link: { s: 'down', reason } }]));
  const noToken = () => down('この画面の鍵がないか、古くなっています。log10-gui が表示した URL（home の gui-web.url にもあります）を開いてください');
  let reconnect = false;
  const connect = () => {
    ws = new WebSocket(proto + location.host + '/ws');
    ws.onopen = () => {
      ws.send(token);
      let waiting = pending.splice(0);
      if (reconnect) {
        // A new socket is a new shell: silent until `ready`, which it answers with the saved
        // state. So the latest save goes first; older saves and acks of the old socket are void.
        if (lastSave) ws.send(lastSave);
        ws.send('{"t":"ready"}');
        waiting = waiting.filter(s => !/^{"t":"(save|ack|ready)"/.test(s));
      }
      reconnect = true;
      for (const s of waiting) ws.send(s);
    };
    ws.onmessage = e => {
      if (typeof e.data === 'string') log10_recv(e.data);
    };
    ws.onclose = e => {
      // 4401: the token was refused. Another launch made a new one, so retrying cannot help.
      if (e.code === 4401) return noToken();
      down('ブラウザの接続が切れました。再接続中…');
      setTimeout(connect, 1500);
    };
  };
  if (token) connect();
  else noToken();
}
