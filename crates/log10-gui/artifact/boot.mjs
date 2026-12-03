// A React (JSX/TSX) artifact in its frame (extensions.md §6.6). Babel compiles the source here, in
// the frame, never in the shell. The result runs as a module through a blob: import, which takes
// this script's nonce, so no 'unsafe-eval' and no 'unsafe-inline' are needed. Recharts and Lucide
// are published only as UMD files: they load as classic scripts, and their imports are rewritten
// to read the globals they set.
const root = document.getElementById('root');
const classic = src =>
  new Promise((ok, no) => {
    const s = document.createElement('script');
    s.src = src;
    s.onload = ok;
    s.onerror = () => no(new Error(`${src} を読めません`));
    document.head.append(s);
  });

// Lucide's icons are [tag, attributes] lists; this draws one the way lucide-react does.
const lucide = React =>
  new Proxy(
    {},
    {
      get(_, key) {
        const name = String(key).replace(/^Lucide/, '').replace(/Icon$/, '');
        const node = globalThis.lucide?.icons?.[name];
        if (!node) return undefined;
        return ({ size = 24, color = 'currentColor', strokeWidth = 2, className, ...rest }) =>
          React.createElement(
            'svg',
            {
              xmlns: 'http://www.w3.org/2000/svg',
              width: size,
              height: size,
              viewBox: '0 0 24 24',
              fill: 'none',
              stroke: color,
              'stroke-width': strokeWidth,
              'stroke-linecap': 'round',
              'stroke-linejoin': 'round',
              class: className,
              ...rest,
            },
            node.map(([tag, attrs], i) => React.createElement(tag, { key: i, ...attrs })),
          );
      },
    },
  );

// `import {A as B} from 'recharts'` → `const B = globalThis.__libs['recharts']['A']`.
const fromGlobals = names => ({ types: t }) => ({
  visitor: {
    ImportDeclaration(p) {
      const name = p.node.source.value;
      if (!names.includes(name)) return;
      const lib = t.memberExpression(
        t.memberExpression(t.identifier('globalThis'), t.identifier('__libs')),
        t.stringLiteral(name),
        true,
      );
      p.replaceWithMultiple(
        p.node.specifiers.map(s =>
          t.variableDeclaration('const', [
            t.variableDeclarator(
              t.identifier(s.local.name),
              t.isImportSpecifier(s)
                ? t.memberExpression(lib, t.stringLiteral(s.imported.name ?? s.imported.value), true)
                : lib,
            ),
          ]),
        ),
      );
    },
  },
});

try {
  const src = JSON.parse(document.getElementById('src').textContent);
  const React = await import('react');
  const { render } = await import('react-dom');
  globalThis.__libs = {};
  if (src.includes('recharts')) {
    // The UMD file reads React, ReactDOM and ReactIs from globals.
    const isFragment = v => v?.type === React.Fragment;
    Object.assign(globalThis, { React, ReactDOM: React, ReactIs: { isFragment } });
    await classic('/rt/recharts.js');
    globalThis.__libs.recharts = globalThis.Recharts;
  }
  if (src.includes('lucide-react')) {
    await classic('/rt/lucide.min.js');
    globalThis.__libs['lucide-react'] = lucide(React);
  }
  await classic('/rt/babel.min.js');
  const code = globalThis.Babel.transform(src, {
    filename: 'artifact.tsx',
    presets: [['react', { runtime: 'automatic' }], 'typescript'],
    plugins: [fromGlobals(Object.keys(globalThis.__libs))],
  }).code;
  const mod = await import(URL.createObjectURL(new Blob([code], { type: 'text/javascript' })));
  const App = mod.default ?? Object.values(mod).find(v => typeof v === 'function');
  if (!App) throw new Error('export default のコンポーネントがありません');
  render(React.createElement(App), root);
} catch (e) {
  root.textContent = String((e && e.stack) || e);
}
