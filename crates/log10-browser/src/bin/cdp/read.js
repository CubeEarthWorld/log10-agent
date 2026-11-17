// Runs in the engine's isolated world: the page's scripts share the DOM but not this global.
// Returns the visible page as short lines; interactive elements get [n], kept in globalThis.__l10.
(() => {
  const refs = [];
  globalThis.__l10 = refs;
  const out = [];
  let budget = 40000;
  const skip = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "SVG", "HEAD", "IFRAME"]);
  const clean = (s) => (s || "").replace(/\s+/g, " ").trim();
  const shown = (el) => {
    const s = getComputedStyle(el);
    if (s.display === "none" || s.visibility === "hidden") return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 || r.height > 0 || el.children.length > 0;
  };
  const role = (el) => {
    const r = el.getAttribute("role");
    if (r) return r;
    const t = el.tagName;
    if (t === "A" && el.hasAttribute("href")) return "link";
    if (t === "BUTTON") return "button";
    if (t === "INPUT") return el.type === "hidden" ? null : "input:" + (el.type || "text");
    if (t === "SELECT") return "select";
    if (t === "TEXTAREA") return "textbox";
    if (t === "SUMMARY") return "summary";
    if (el.isContentEditable && !(el.parentElement && el.parentElement.isContentEditable)) return "textbox";
    return null;
  };
  const name = (el) =>
    clean(
      el.getAttribute("aria-label") ||
        (el.tagName === "INPUT" || el.tagName === "TEXTAREA" ? "" : el.innerText) ||
        el.getAttribute("placeholder") ||
        el.getAttribute("title") ||
        el.getAttribute("alt") ||
        el.getAttribute("name") ||
        ""
    ).slice(0, 100);
  const emit = (line) => {
    if (budget <= 0 || !line) return;
    if (out.length && out[out.length - 1] === line) return;
    out.push(line);
    budget -= line.length + 1;
  };
  const walk = (node) => {
    for (const c of node.childNodes) {
      if (budget <= 0) return;
      if (c.nodeType === 3) {
        emit(clean(c.textContent).slice(0, 300));
        continue;
      }
      if (c.nodeType !== 1 || skip.has(c.tagName.toUpperCase()) || !shown(c)) continue;
      const r = role(c);
      if (r) {
        const n = refs.push(c) - 1;
        let line = `[${n}] ${r} "${name(c)}"`;
        if ("value" in c && typeof c.value === "string" && c.value && c.type !== "password")
          line += ` value="${clean(c.value).slice(0, 100)}"`;
        if (c.type === "checkbox" || c.type === "radio") line += c.checked ? " checked" : "";
        if (c.disabled) line += " disabled";
        emit(line);
        if (r === "select" || r.startsWith("input") || r === "textbox" || r === "link" || r === "button") continue;
      } else if (/^H[1-6]$/.test(c.tagName)) {
        emit("#".repeat(+c.tagName[1]) + " " + clean(c.innerText).slice(0, 200));
        continue;
      }
      walk(c);
    }
  };
  if (document.body) walk(document.body);
  if (budget <= 0) out.push("[the page is longer; scroll and read again for more]");
  return out.join("\n");
})()
