---
name: artifact
description: Make a page, chart, diagram or document the person views in log10's viewer (HTML, React, SVG, Mermaid, Markdown, TeX, code).
---
An artifact is one file you write with `write` (and change with `edit`) at
`.log10/artifacts/<name>.<kind>` in the workspace. Nothing else is needed: the person opens it from
the conversation. Tell them the file name. Write a new name for a new artifact; edit the file to
change it.

Kinds, by extension:
- `.html`: a whole page. Inline `<script>` and `<style>` work.
- `.jsx` or `.tsx`: React. `export default` one component; it is rendered into the page.
- `.svg`: an image.
- `.mmd`: a Mermaid diagram (only the diagram text; no mindmap or architecture diagrams).
- `.tex`: a formula in TeX (only the TeX, drawn as MathML).
- `.md`: Markdown. `.txt`: plain text. Any other extension is shown as highlighted code.

Imports you can use:
- `react`, `react-dom` (Preact underneath: hooks, `createContext`, `forwardRef` work) and
  `katex`: in `.jsx`/`.tsx` and in `<script type="module">` of `.html`.
- In `.jsx`/`.tsx` only: `recharts` (line and bar charts: `LineChart`, `BarChart`, `XAxis`,
  `YAxis`, `CartesianGrid`, `Tooltip`, `Legend`, `ResponsiveContainer`; set
  `isAnimationActive={false}`), `lucide-react` (icons), and Tailwind classes in `className`.
Nothing else can be imported: no other package and no URL.

The artifact runs closed off: it cannot reach the network or the person's files, and cannot open
windows, submit forms or download. So:
- Put all data in the file itself. `fetch`, CDN links, web fonts and remote images do not load.
- Use inline SVG or `data:` URLs for images.
- Do not use `localStorage`, cookies or IndexedDB; keep state in memory.
- Do not ask the person to paste secrets into it.

Where it cannot run (a browser opened on log10's address, or before its libraries are installed),
the person sees the source instead, so keep it readable.
