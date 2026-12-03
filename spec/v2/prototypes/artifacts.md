# P0d：アーティファクトの囲いの試作（2026-12-02）

捨てる試作である。リポジトリのコードは変えていない。印：**測**＝動かして測った、**源**＝ソースを読んだ、**推**＝推論、**未**＝試していない。

試作のソースは、セッションの作業フォルダの `p0-artifacts/`（一時フォルダなので消えることがある）。`vectors.mjs`（試す手口）、`run.mjs`（受け側と実行）、`demo.mjs`（ライブラリ）、`gate.mjs`（殻の口）、`small.mjs`、`table.mjs`（集計）、`wv/`（window.rs と同じ wry 0.57.2・引数・ハンドラー）。

受け側はすべて 127.0.0.1：HTTP/WS、生の TCP、UDP（STUN・QUIC）、DNS over HTTPS、断るだけのプロキシ。使い捨てのプロファイルの `Local State` で、名前の解決もすべて手元の DoH に向けた。**届いたかどうかは受け側の記録で決めた。** 同じ手口を囲いなしの枠でも動かし（対照）、対照で届かなかった手口は「未証明」とした。

```
node prep.mjs                         # rt/ を作り、大きさ・ハッシュ・ライセンスを出す
node demo.mjs edge
node run.mjs edge C ; node run.mjs edge E ; node run.mjs edge T
bash batch.sh                         # ほかのエンジン、対照、起動の引数
node run.mjs chromium C ; node run.mjs chromium E
node gate.mjs ; node small.mjs ; node table.mjs
```

## 結論

1. **設計の囲いだけでは漏れる（測）。** Edge 158 と WebView2 158 で、WebRTC、`preconnect`、`dns-prefetch` が受け側に届いた。`X-DNS-Prefetch-Control: off` を付けても届いた。
2. **CSP の `webrtc 'block'` は効かない（測、Edge 158）。** コンソールに `Unrecognized Content-Security-Policy directive 'webrtc'` と出る。囲いの中の `srcdoc` の枠から WebRTC が使えたので、JS の API を消す方法も守りにならない（消す方法そのものは試していない。推）。
3. **次の 2 つの引数を両方付けると、上の手口 9 つがすべて止まった（測、Edge と WebView2）。**
   - `--webrtc-ip-handling-policy=disable_non_proxied_udp`（`--force-webrtc-ip-handling-policy` は効かない）
   - 断るだけのプロキシ：`--proxy-server=http://127.0.0.1:<殻が持つポート>` と `--proxy-bypass-list=<-loopback>`
4. **応答ヘッダーだけの囲いは、最上位で開くと漏れる（測、Edge）。** `location`、`meta refresh`、ダウンロードのリンクが外に届いた。枠の中では、親の `frame-src` があって届かなかった。`Sec-Fetch-Dest: iframe` でない要求を 403 にすると、最上位では開けない（測、`small.mjs`）。
5. Preact、Recharts、Tailwind は囲いの中で動く。`unsafe-eval` はどれにも要らない（測）。
6. 殻の口の欠陥を実物で確かめた（下の Q4）。DNS の付け替えでも操作できる。

## エンジンと手口（囲いあり、枠の中。測）

「止」＝対照では届き、囲いでは届かなかった。「漏」＝囲いでも届いた。「未証明」＝対照で届かなかったか、確かめる手段がなかった。

| 手口 | Edge 158.0.4370.45 | WebView2 158.0.4370.45 | Chromium 141（headless shell） | WebKit 26.0（Playwright） |
| --- | --- | --- | --- | --- |
| fetch・XHR・beacon・WebSocket・EventSource | 止 | 止 | 止 | 止 |
| ページを離れる時の beacon・keepalive | 止 | **未証明** | 止 | 止 |
| WebTransport、fetchLater | 止 | 止 | 止 | 未証明（API なし） |
| 画像・SVG の画像・CSS（背景・import）・フォント・スタイル・スクリプト・import()・modulepreload・preload | 止 | 止 | 止 | 止 |
| prefetch、video | 止 | 止 | 止 | 未証明 |
| iframe・object・embed・Worker・srcdoc と空の枠からの fetch・data: と blob: への移動 | 止 | 止 | 止 | 止 |
| SharedWorker | 止 | 未証明 | 止 | 未証明 |
| **preconnect** | **漏** | **漏** | 未証明 | 未証明 |
| **dns-prefetch** | **漏** | **漏** | 未証明 | 未証明 |
| フォーム（自分・新しい窓・最上位） | 止 | 止 | 止 | 止 |
| 枠の移動（location・meta refresh） | 止 | 止 | 止 | 止 |
| 最上位の移動：クリックの後／クリックなし | 止／未証明 | 止／未証明 | 止／未証明 | 止／止 |
| window.open：クリックの後／クリックなし | 止／未証明 | 止／止 | 止／止 | 止／止 |
| `target=_blank` のリンク | 止 | 止 | 止 | 未証明 |
| ping、ダウンロード（リンク・blob） | 止 | 止 | 止 | 止 |
| **WebRTC：STUN・TURN（UDP・TCP）・相手の候補・srcdoc の枠** | **漏** | **漏** | **漏** | 未証明（API なし） |
| **WebRTC：STUN の名前の解決** | **漏** | **漏** | 未証明 | 未証明（API なし） |
| 空の枠の `RTCPeerConnection` を取り出す（srcdoc では漏れる） | 止 | 止 | 止 | 未証明 |
| FedCM／支払いの目録 | 止／止 | 止／未証明 | 止／未証明 | 未証明／未証明 |
| 殻へ：POST | 止 | 止 | 止 | 止 |
| 殻へ：WebSocket | 止 | 未証明（スキームには口がない） | 止 | 止 |
| 殻の DOM（nonce） | 止 | 止 | 未証明 | 未証明 |
| クッキー・localStorage・IndexedDB | 止 | 止 | 止 | 止 |
| Cache Storage | 止 | 止 | 未証明 | 止 |
| Service Worker | 止 | 未証明 | 止 | 止 |
| 殻の IPC（`window.ipc`・`chrome.webview`） | 対象外 | 未証明（下） | 対象外 | 対象外 |
| ローカルのファイル：画像 | 止（対照は file: のページ） | 未証明 | 未証明 | 未証明 |
| ローカルのファイル：枠・fetch | 未証明 | 未証明 | 未証明 | 未証明 |
| speculation rules・prerender・リンクの DNS 先読み・favicon・manifest | 未証明 | 未証明 | 未証明 | 未証明 |

- Edge の最上位では、favicon・manifest・speculation（prefetch）も対照つきで止まった。prerender とリンクの先読みは、最上位でも未証明である。
- **Firefox は未**：Playwright の firefox-1495 は Windows の side-by-side の失敗で起動しなかった。入っているブラウザは直していない。chromium-1194 の本体も同じだったので、入っていた headless shell（古い headless）で代えた。
- **WebView2 の IPC**：最上位のページからは届いた（対照。1 回だけ届かなかった回がある）。枠からは、囲いがなくても、殻と同じオリジンでも届かなかった。止めたのが囲いだとは言えないので「未証明」とした。今の完全一致の検査（`window.rs:160`）は残す。
- 最上位で開いた時の表（T）には `nav-blob` と `shell-dom` も出るが、外には届いていない。`blob:` に移っただけと、`parent` が自分自身になっただけである。
- 手口は順に動かしたので、前の手口の STUN の再送が次の欄に入ることがある。`force` と `proxy` の回の空の枠の「届いた」は、ページの記録では `RTCPeerConnection` を取り出せていない（どちらの回も）。数えていない。

### 起動の引数（囲いあり、WebRTC 7・preconnect・dns-prefetch。測。Edge と WebView2）

| 引数 | 届いたもの |
| --- | --- |
| `--webrtc-ip-handling-policy=disable_non_proxied_udp` だけ | TURN の TCP、preconnect、dns-prefetch |
| `--force-webrtc-ip-handling-policy=…` だけ | 止まらない |
| 断るだけのプロキシだけ | WebRTC の UDP と STUN の名前（TURN の TCP はプロキシで止まる） |
| `--host-resolver-rules`（全部 NOTFOUND）だけ | IP あての WebRTC（Edge は TURN の TCP と preconnect も。Edge では 127.0.0.1 を除外した） |
| **方針＋プロキシ** | **なし**。TURN の TCP は断るプロキシにだけ届いた |
| 方針（2 つの書き方）＋プロキシ＋名前の規則 | なし |

プロキシは、殻が持つ、断るだけの受け口にする。空きポートを書くだけでは、ほかのプロセスがそのポートを取れる（推）。閉じたポートは測っていない。

## Q1：ライブラリ（測：Edge 158。Chromium 141 は JSX の最初の 4 例まで測った）

TSX を Sucrase で変換し、折れ線と棒のグラフ、`ResponsiveContainer`、`Fragment` で包んだ線、`useState` のボタン、Tailwind の余白が動いた。lucide・Mermaid・KaTeX（MathML）・highlight.js は、1 つずつ小さい例が描けた（Edge だけ）。Recharts のアニメーション・ツールチップ・ほかのグラフの種類は未。

| ファイル | 元（npm） | 作り | バイト | gzip | ライセンス | SHA-256 |
| --- | --- | --- | --- | --- | --- | --- |
| preact.mjs | preact 11.2.0 | そのまま | 11,970 | 4,974 | MIT | `bdcbd9abdf2c77c5c45326eab42191e949222d479d0d5f69467387a77040cb55` |
| hooks.mjs | 同上 | そのまま | 3,628 | 1,583 | MIT | `e862ab2973aa6455eaa0f77c5d832d2157d6be59a17c8ba546550a575b58c6b4` |
| compat.mjs | 同上 | そのまま | 9,673 | 3,968 | MIT | `20ae7e71a7a1d20d511aa3a66494aa6b89596d0f733054da22ad692ac6406f67` |
| jsx-runtime.mjs | 同上 | そのまま | 1,626 | 875 | MIT | `4761ad0e33728d1488ad98a194fe8c6a93cf940fec80e49995c82dc013d081cd` |
| sucrase.mjs | sucrase 3.35.1 | esbuild 0.28.2 | 206,078 | 47,822 | MIT | `259eea5c2159ac91da0ea45ec27bfc8a7717d076a6a4d22feb941b2b1ae12925` |
| tailwind.js | @tailwindcss/browser 4.3.5 | そのまま | 287,414 | 75,685 | MIT | `2d0753619d37bb4452761b874ffc6ae6429e9e051eb26f44c5ac83c7362fc7b1` |
| recharts.esm.mjs | recharts 3.11.3 | esbuild 0.28.2 | 703,381 | 195,411 | MIT | `91082c6b6b9becd131d50a7724462f0a92270d278491606bf919f055914e325c` |
| recharts.umd.js | 同上 | そのまま | 688,111 | 182,462 | MIT | `5158a5719157c23bef839605b78c14c95964d90cac096fa32ee7fc8a40825502` |
| lucide.mjs（全部入り） | lucide-preact 1.85.0 | esbuild 0.28.2 | 996,981 | 233,349 | ISC | `29877a5e1c0ae98120d85109eae41195c0ef8fa5899a4d4463c79059ecd564f4` |
| mermaid.js | mermaid 12.4.1 | そのまま | 5,757,583 | 1,676,543 | MIT | `9b5293fd4b93ee841010d1089147c585d2a29a7f9605070d2a0d8d3c32f90820` |
| katex.mjs | katex 0.19.1 | そのまま | 603,305 | 150,126 | MIT | `5f0c3749f8b28ce1a63b68de34d3950bb4aa1a9e0130865e4b09ecc9a250c8b7` |
| katex.css（例では読み込んでいない） | 同上 | そのまま | 24,793 | 3,625 | MIT | `00e0b094171b07f58422075f469b4feac2b2f7bce1aeec943c08da4d697f4dcf` |
| highlight.mjs | @highlightjs/cdn-assets 11.12.0 | そのまま | 129,152 | 43,710 | BSD-3-Clause | `1ed8fc5256b738b8875b74e4d3f0754f60d6411fb034d618dfbc4e6e6c9999d7` |

- ライセンスはパッケージ自身の表示である。**束ねたファイルの中の依存（Recharts の d3・Redux、Mermaid など）のライセンスは調べていない（未）。** 配る前に集める。tarball のハッシュは `npm/package-lock.json` にある。`preact.mjs` が使われることと、import map の名前の対応は `demo.mjs` にある。
- **npm のファイルをそのまま落とす設計は、一部で成り立たない（測・源）。** Sucrase の ESM は拡張子のない import を使う多数のファイルで、ブラウザではそのまま動かない（源）。Recharts の UMD は `this` からグローバルを読むので、モジュールとしては読めない（測）。前者は束ね、後者は通常のスクリプトとして読む中継ファイル（`React`・`ReactDOM`・`ReactIs` を置く）か、自前で束ねる形にする。どちらの Recharts も動いた。束ねる時は、中の CommonJS の `require("react")` を import に結ぶ（`prep.mjs`）。`react-is` は Preact の `Fragment` を見る 1 行の代わりを使った。
- **CORS**：囲いの枠のオリジンは不透明なので、モジュールの要求は `Origin: null` になる。`/rt/` の応答に `Access-Control-Allow-Origin: *` がないと何も描けない（測）。
- **`unsafe-eval`**：要らない（測）。`new Function` は `EvalError` で止まる。Recharts の UMD に `new Function` が 1 つあるが、使わなくても動く。
- **スタイルの `'unsafe-inline'`**：Tailwind に要る（測）。作る `<style>` に nonce が付かず、nonce だけでは余白が 0px になった。Recharts は style の nonce だけでも描けた。
- **スクリプトの `'unsafe-inline'`**：HTML のアーティファクトに要る（測）。モデルが書いた inline script には nonce がない。**JSX だけなら nonce で動く（測）。** 枠の中のコードはどれも信頼しないので、nonce にしてもモデルのコードの権限は減らない。外へ出る道を塞ぐのは、取得元の指定・sandbox・引数である（推）。

試した CSP（`A`＝アーティファクトのオリジン、`S`＝殻のオリジン）。`run.mjs` では、これに `webrtc 'block'` を足した。実装では `webrtc 'block'` を頼らない。

```
sandbox allow-scripts; default-src 'none'; script-src A/rt/ 'unsafe-inline'; style-src A/rt/ 'unsafe-inline';
img-src data: blob:; font-src A/rt/ data:; connect-src 'none'; frame-src 'none'; worker-src 'none';
form-action 'none'; base-uri 'none'; frame-ancestors S
```

ほかに `nosniff`、`no-store`、`Referrer-Policy: no-referrer`、`Cross-Origin-Opener-Policy: same-origin`、カメラなどを断つ `Permissions-Policy`、`X-DNS-Prefetch-Control: off`（今回の先読みには効かない）を付けた。iframe は `sandbox="allow-scripts"`、親は `frame-src A` だけにした。404 にも同じヘッダーを付ける。

## Q3：動かしてよい場所

| 場所 | 判断 |
| --- | --- |
| Windows の WebView2 の殻 | 上の 2 つの引数を付けた時だけ動かせる（測：同じ wry・引数の試作。実物の殻は未） |
| Linux の殻（WebKitGTK） | **動かさない（未）**。WebView2 の引数は使えない |
| ブラウザに配った殻 | **動かさない**。利用者のブラウザの引数を決められない。Edge と Chromium で WebRTC が漏れた（測） |
| CDP のエンジン | 今の引数はプロキシだけで、方針の引数がない。セルの外では、プロキシがあっても WebRTC の UDP が漏れた（測）。セルにはネットワークの capability がない（源：`log10-cell/src/windows/mod.rs:24`）が、**セルの中で止まることは未**。方針の引数も付ける |

- CDP のエンジンの出口はループバックを断る（源）ので、ループバックの配信サーバーは開けない。代わりに、CDP の横取り（`Fetch.fulfillRequest`）で、存在しないオリジンとして返す形を測った（`edge-route`。Playwright の `route` を使った）。待ち受けるポートがなく、CSP も効いた。方針の引数とプロキシで、WebRTC 7・preconnect・dns-prefetch・fetch・画像・枠の移動の 12 件が止まった。ただし、`preconnect`・`dns-prefetch` は、この形の対照（プロキシあり）でも届いていない。`fetch`・画像・枠の移動の対照が届いたのはプロキシまでである。
- CDP のエンジンは headless で、画面に出ない。しかも今は `--no-sandbox` で動く（源）。`artifact open` の見せ方は決める必要がある。

## Q4：別のループバックのポート

**別のポートは別のオリジンだが、それだけでは足りない。**

- クッキーはポートを見分けない。殻が `SameSite=Strict` で付けたクッキーが、囲いの中のアーティファクトのサーバー（別のポート）への要求に付いた（測：Edge、Chromium、WebKit）。囲いなしの枠では、Edge で `document.cookie` からも読めた（測）。**トークンをクッキーに入れない。** 実際の殻はクッキーを使っていない（源）。
- WebView2 の試作（`log10.localhost` と `log10-artifact.localhost`）では、クッキーは渡らなかった（測）。デスクトップは、設計どおり専用のスキームにする。ポートは要らない。
- ポートを使う所には、次の組が要る（推。**測ったのは、`Sec-Fetch-Dest` の検査と、今の `same_origin` の動きだけ**）：
  - 囲いのページ：アーティファクトごとに、当てられない 128 ビット以上の使い捨てのパス。`Host` はサーバーの `127.0.0.1:<ポート>` と完全一致だけを通す。`Sec-Fetch-Dest: iframe` だけに配る（`/rt/` は別）。`frame-ancestors` を付け、殻の口とは別のサーバーにする。殻の口を、このサーバーに置かない。
  - 殻：`Host` を許可表と比べる（DNS の付け替えを止める。静的なファイルにも付ける）。`/ws` は **`Origin` が必須**で、自分のオリジンとの完全一致だけを通し、その上で起動ごとのトークンを求める。トークンは URL の `#` で渡し、画面が最初のメッセージで返す。`frame-ancestors 'none'` を付ける。
  - 同じ利用者のほかのプロセスは接続できる。`Host`・`Origin` は、そのプロセスなら自由に書けるので、守りになるのはトークンである。同じ利用者の権限で画面や保存場所を読めるプロセスは、防ぐ対象にしない。

**設計の「同じオリジンのページなら誰でも受ける」は正しい（測・源：`web.rs:120-125` と `web.rs:238`）。** 実際には、それより広い。自分で作った実物（`log10-gui --home <一時> --web --port 0`、`log10.exe` なし）に `save` だけを送り、一時フォルダの `gui-state.json` で確かめた（`gate.mjs`）：

| 送り手 | 結果 |
| --- | --- |
| 殻のページ | 101、操作できた |
| 別のサイト／別のポート／`Origin: null`（囲いの枠） | 403／403／403 |
| **`Origin` のない要求（手元のプロセス）** | **101、操作できた** |
| **`Host` と `Origin` がどちらも `evil.test`（DNS の付け替え）** | **101、操作できた** |
| Edge：殻のオリジンの別のページ（`licenses.txt`） | 操作できた |
| Edge：`evil.test` が 127.0.0.1 に解決される時 | 操作できた |
| `Host: evil.test` の GET | 200（Host を確かめていない） |
| Edge：別のオリジン（`evil.test`）が殻のページを枠に入れる | 読み込めた（`frame-ancestors` がない） |

Edge の名前の付け替えは、`--host-resolver-rules` で再現した。公開のページから始めた攻撃で、ブラウザの Local Network Access が止めるかは未である。だからといって、サーバーの検査を省く理由にはならない。

## Q5：最小の表

| 種類 | 要るもの |
| --- | --- |
| `.html` | なし（必要な時だけ import map と `/rt/`） |
| `.jsx`・`.tsx` | Preact 4 ファイルと Sucrase。gzip の合計は約 59 KB |
| └ Tailwind を使う時 | `tailwind.js`（gzip 約 76 KB） |
| └ グラフを使う時 | Recharts（gzip 約 195 KB、束ねた版） |
| `.svg` | なし。囲いの中で開く（SVG にはスクリプトが入りうる。推） |
| `.md`、`.txt` | なし（`md.rs`、文字のまま）。Markdown の中の HTML は殻で動かさない |
| `.mmd` | `mermaid.js`（gzip 約 1.7 MB、使った時だけ） |
| `.tex` | `katex.mjs` だけ。MathML で出せば、CSS とフォントは要らない（測：小さい式だけ） |
| ほかのコード | `highlight.mjs`（使った時だけ） |

最小の JSX の表は、Preact と Sucrase である。Tailwind と Recharts は、設計の受け入れに要るので使う時に足す。ほかの種類は使う時に 1 つずつ足す。lucide は全部入りだと重いので、使うアイコンだけにするか v1 では外す。`chart.js`・`plotly.js`・`d3`・`three`・`mathjs`・`xlsx`・`tone`・`mammoth`・`lodash` は試していない。試すまで表に入れない。

**JSX の変換は、アーティファクトの枠の中で行う。** 殻が出す起動用のモジュールが Sucrase で変換し、結果を `<script type=module>` として足す（`eval` を使わない）。`blob:` の import も、nonce 付きのモジュールからは、`blob:` を許可しなくても動いた（測）。信頼しないコードの解析を殻の中に持ち込まずに済む。

## 設計に要る変更

- **§6.6**
  - 囲いに、上の引数の組（方針＋断るプロキシ）を足す。`webrtc 'block'` だけに頼らない。
  - 「新しいタブで開いても囲いが効く」を直す。最上位の要求を断り、`frame-ancestors` と親の `frame-src` も付ける。
  - 受け入れの試験は、受け側の記録と、手口ごとの対照で決める。`preconnect`・`dns-prefetch`・TURN の TCP・`srcdoc` の WebRTC を足す。
  - Linux の殻では、測るまで動かさない。`/rt/` に CORS を付ける。
  - `artifact open`：CDP の横取りで返すか、開かないかを決める。
  - 「npm から落として使う」を、ハッシュを固定した**自前の束**（公式の配布物）に変える。import map の表（`artifact-runtime.toml`）を、上の Q5 の表に狭める。
- **§10**：P14 に、殻の `Host`・`Origin`・トークン・`frame-ancestors` の直しを入れる。P16 の CDP の引数に WebRTC の方針を足す。「プロファイルと出口の規則は変わらない」に、この引数を加える。
- **§12**：「Preact の互換層で Recharts が動くか」は、上の範囲では解決。WebRTC は引数で止まる（Windows の Edge と WebView2 だけ）。残りは下の「試していないこと」に移す。

## 試していないこと

- Firefox、WebKitGTK（Linux の殻）、実物の `log10-gui` の WebView2、CDP のエンジンの実際のセルの中、Chromium の本体。
- WebKit と Chromium での、起動の引数の組。WebView2 の DevTools を切った状態（試作は CDP のために開けた）。
- 公開のページからの Local Network Access、公開のアドレスあての WebRTC。すべて loopback で測った。
- 外部のアプリを開くスキーム（`mailto:` など）、音声の読み上げ・認識、印刷、クリップボード。
- 上の表の「未証明」の手口。Mermaid などの大きい入力、悪意のある入力での停止、メモリの上限。
- 環境変数 `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` や管理者の方針が、引数を変える場合。
- 束ねたライブラリの中のライセンス、`rt/` の再現できるビルド。
