// G0 measuring harness, identical in both variants.
// g0paint: wall clock (ms) after the frame that shows the 1,000 rows has been painted.
window.g0paint = cb => requestAnimationFrame(() => requestAnimationFrame(() => cb(Date.now())));
// g0bench: 120 synthetic keystrokes while the stream runs. For each: ms from the input event to the
// mirror (what the person sees) holding the new text (dom), and to the next frame start (vis).
window.g0bench = cb => {
  const ta = document.querySelector('.composer textarea');
  const mir = document.querySelector('.composer .mirror');
  const dom = [], vis = [];
  let i = 0;
  const step = () => {
    if (i === 120) return cb({ dom: dom.slice(20), vis: vis.slice(20) });
    const v = ta.value.length > 120 ? 'a' : ta.value + (i % 7 === 6 ? ' ' : 'a');
    let t0 = 0, done = false;
    const seen = () => {
      if (done || mir.textContent !== v) return;
      done = true;
      ob.disconnect();
      dom.push(performance.now() - t0);
      requestAnimationFrame(() => { vis.push(performance.now() - t0); i++; setTimeout(step, 40); });
    };
    const ob = new MutationObserver(seen);
    ob.observe(mir, { subtree: true, childList: true, characterData: true });
    ta.focus();
    ta.value = v;
    t0 = performance.now();
    ta.dispatchEvent(new InputEvent('input', { bubbles: true, inputType: 'insertText', data: 'a' }));
    seen(); // a renderer that updates the DOM inside the event handler is already done
  };
  step();
};
// g0probe: bursts of 5 inputs with no gap (fast typing / IME updates). Counts bursts whose final
// text was overwritten by a late echo of an older value from the renderer.
window.g0probe = async cb => {
  const ta = document.querySelector('.composer textarea');
  const mir = document.querySelector('.composer .mirror');
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const put = v => { ta.value = v; ta.dispatchEvent(new InputEvent('input', { bubbles: true })); };
  let lost = 0;
  for (let k = 0; k < 50; k++) {
    put('');
    await sleep(30);
    let v = '';
    for (let j = 0; j < 5; j++) put(v += 'x');
    await sleep(80);
    if (ta.value !== v || mir.textContent !== v) lost++;
  }
  put('');
  cb({ lost, of: 50 });
};
