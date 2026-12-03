# モデルの試作（P0a：genai、P0b：mistral.rs）

2026-12-02、Windows 11、rustc 1.98.1。使い捨ての試作で、リポジトリのコードは変えていない。実際の接続先には送らず、鍵も重みも使っていない。確かさは、**測定**（動かした）、**ソース**（その版のソースを読んだ）、**推測** に分けて書く。

試作のソース：セッションの作業フォルダの `p0-models/`（`genai/`：依存・要求・大きさ、`wasm/`：通信を差し替える版、`engine/`：mistral.rs、`cell/`：セルの受け口）。一時フォルダなので、消えることがある。

## P0a：genai 0.7.6

### 依存（測定）

`genai = { version = "=0.7.6", default-features = false }` に、proto と kernel、自前の reqwest 0.13.5（`rustls-no-provider`、暗号は `rustls-rustcrypto`、根は `webpki-roots`）を合わせた。

```
cargo tree -p portable --target <T> -e normal,build --prefix none
cargo tree -p portable --target aarch64-linux-android -e normal,build -i cc
```

- Windows・Linux（gnu、musl）・macOS・Android・iOS・wasm32 の 10 ターゲットで調べた。この 10 ターゲットで見たのは、TLS を足す前の依存である。TLS を足した形は、`log10-host` を含めて Windows（x86_64）・Linux（x86_64、gnu）・macOS で、`log10-host` なしで Android と iOS で調べた。**どれにも aws-lc・ring・openssl・native-tls はない。** Linux に `openssl-probe` が出るが、証明書の場所を探すだけで、OpenSSL は使わない。
- **`cc` はどのターゲットにもある。** 親を調べた所では blake3 のビルド依存だった。今の `log10-host` にも同じ形で入っている。`pure` なので C はコンパイルしない。genai が足したものではない。関門 7 の「cc がない」は、今のままでも満たせない。
- `rustls-no-provider` は `rustls-platform-verifier` を入れる（Android では `jni` も）。こちらの TLS の設定を渡すので、証明書の検査には使わない（推測）。a2a も同じ feature を使っている。
- genai は reqwest の gzip・charset・http2・json・stream と、tokio の `rt-multi-thread`・`test-util` を有効にする。

### `log10-host` なしの `cargo check`（測定）

| ターゲット | 結果 |
| --- | --- |
| aarch64-linux-android | **通った**（TLS を含む）。リンクと実機は試していない |
| aarch64-apple-ios | **確かめていない。** ターゲットがなく `error[E0463]: can't find crate for core`（`rustup target add aarch64-apple-ios` が要る。共有のツールチェーンは変えなかった）。依存の木には C のコードを作るものがない |
| wasm32-unknown-unknown | **通らない**（下） |

wasm32 で最初に出た誤り（`--keep-going`）：

```
tokio 1.54.1 src/lib.rs:516: Only features sync,macros,io-util,rt,time are supported on wasm.
uuid 1.29.2 src/rng.rs:104: to use `uuid` on `wasm32-unknown-unknown`, specify a source of randomness using one of the `js`, `rng-getrandom`, or `rng-rand` features
```

uuid の `js` と、reqwest の wasm 版は wasm-bindgen を使う。zenist_todo の wasm は wasm-bindgen を使わず、乱数をホストから受け取る。だから、この2つでコンパイルできても、そのままでは使えない。

**通信を差し替える最小の変更。** genai の中で reqwest に依存するのは 5 ファイルだけである（`webc/web_client.rs`、`webc/stream_transport.rs`、`webc/error.rs`、`client/builder.rs`、`client/web_config.rs`）。ほかは `http` と `url` の型の再公開を使っているだけ。`Transport` トレイトを1つ足し、reqwest をその実装にした（`wasm/transport.rs`、`wasm/web_client.rs`、`wasm/patch.py`）。

- 変更は 26 ファイル、+179 行と -136 行（うち 4 ファイルは試験。多くは型の取り込み元の置き換え）。ほかに `Cargo.toml` で、reqwest を wasm32 以外に限り、tokio の機能を分け、uuid を外した（Ollama の呼び出しの番号は連番にした）。
- **wasm32 のリリースビルドが通り、動いた。** 通信を差し替えた `exec_chat_stream` が、Node で決まった応答を最後まで読んだ（`run() = 2`）。**モジュールの import は 0 個**で、wasm-bindgen は要らない。大きさは 1,076,342 バイト（proto、kernel、genai を含む。`wasm-opt` なし）。
- Windows でも、同じ変更で差し替えた通信の試験が通った（`cargo test`、1 件）。reqwest は既定の通信としてビルドされるが、この試験では使っていない。
- 本物にするには残りがある：本文の文字コード（試作は UTF-8 だけ）、公開の `Error::Reqwest` を `Transport` に替えたこと（互換を壊す）、wasm での時間切れ（tokio の時計はランタイムがないと動かない）、取り消し、`otel` と genai 自身の試験（reqwest を直接使う所が残る）。`Send` の制約のため、JavaScript の Promise をそのまま持つ通信は使いにくい。ホストの関数を呼ぶ形なら、zenist_todo の `zn_host_random` と同じ作りにできる見込みである（推測。ホストの通信とはつないでいない）。

### 関門 1・2 の小さい版（測定）

`cargo run -p wire`。ローカルの模擬サーバーで genai の本文を受け、`log10_host::model::encode` と比べた。並列の呼び出し、失敗した結果、呼び出しだけの発話、上限で切れた引数を含む。「型だけ」は genai の型の欄だけ、「+ extra_body」は今の先頭の欄（tools、上限、推論など）を `extra_body` で入れ直した形。

| 形式 | 型だけ | + extra_body | 残る違い（genai で直せない） |
| --- | --- | --- | --- |
| Anthropic | 0〜1 | **0** | なし |
| chat（DeepSeek） | 5〜8 | 3 | 呼び出しだけの発話が `content: ""` になる（今は `null`）。空の `reasoning_content` が消える。切れた引数が二重に符号化される |
| chat（OpenRouter の Anthropic） | 7 | 5 | 上の `content` と引数の違いに加えて、**`cache_control` を 3 か所とも送れない** |
| Responses | 6 | 4 | 利用者の本文の形（文字列にまとまる）、`type: "message"`、推論の項目の `id` が消える。切れた引数が二重に符号化される |

- **Anthropic は、設計の表（§6.1）が「できない」とする2つを送れる。** `defer_loading` は `extra_body` の `tools`、`tool_reference` は生の `ContentPart::Custom` で、どちらも本文にそのまま出た。`is_error`、本文のブロックの区切り、`thinking` も Custom で通る。
- 出力の上限の既定が違う。今の値（Anthropic 32,000、chat 32,768 か 16,384、Responses 16,384）に対し、genai は Anthropic（この試験のモデル）で 64,000、ほかは送らない。上限は毎回渡す。
- セッションのヘッダーは `extra_headers` で送れた。`prompt_cache_key` は専用の欄か `extra_body` で送れる。
- `extra_body` は一番上の欄を丸ごと置き換える（value-ext `x_merge`）。`messages` まで入れれば、同じ本文を作れるはずである（推測）。しかし、その時に genai から得るのはストリームの読み取りだけになる。
- **モデル名が書き換わる。** 推論の指定がないと、genai は末尾の `-low`・`-max` などを推論の強さとして切り取る（`my-model-low` は `my-model` と `reasoning_effort: "low"`）。`ns::model` の `ns::` も消える。`model` は `extra_body` で戻せるが、足された推論の欄は別に扱う必要がある。
- 鍵と宛先は、毎回 `ServiceTarget` で全部渡す。genai の既定のアダプタは、鍵や宛先を環境変数から読むことがある。

**関門 2。** 今の試験（`tests.rs:157`）と同じ見方（配列より前が同じで、要素が前置きになる。`cache_control` は除く）では、4 つの形とも通った。**しかし、本文全体のバイト列は前置きにならない。** genai は配列の後に `max_tokens` などを書くからで（`adapter_shared.rs:209` など）、その値は要求の間で変わらなかった。今の試験は、Anthropic 以外ではバイト列の前置きも求めている。

### ストリーム（測定）

| 場面 | genai | 今の Decoder |
| --- | --- | --- |
| chat：同じ断片に入った並列の呼び出し（#322） | 2 つとも残る | 同じ |
| chat：`[DONE]` のない終わり（`finish_reason` と使用量は届いている） | **`End` が来ない。集めた呼び出しと使用量も来ない** | 完了として扱う |
| chat：途中で切れた | `End` なしで終わる | Retryable |
| chat・上限で切れた引数 | `MaxTokens` と、生の引数 | 同じ |
| Responses・途中で切れた（#349） | **`End(stop=None)` が来る。届き終わった呼び出しも落ちる** | Retryable |
| Anthropic・`message_stop` の前で切れた | `End` なしで終わる | Retryable |
| DeepSeek の使用量 | **`prompt_cache_hit_tokens` と `cost` が落ちる** | 両方読む |
| OpenAI・Anthropic・Responses の使用量 | キャッシュの値が残る | 同じ |

- `End` がないか、`stop_reason` がない終わりは、すべて誤りとして扱う。ただし、`[DONE]` のない完了は、この規則では落ちる。
- `exec_chat_stream` は、ストリームを読み始めるまで送らない。`send` が `Ok` を返す前に、最初の出来事を待つ必要がある。送信の失敗は `Error::WebStream` に包まれ、`Error::status()` と `headers()` は中を見ない（`error.rs:205-226`）。再試行の分類と `retry-after` には、中の `HttpError` を取り出す（ソース）。
- DeepSeek の使用量は、`prompt_tokens_details` がなければ 0 に見える。生の断片を受け取る `with_raw_frame_sink` で読み直せるはずだが、試していない。
- Responses の推論の項目は `encrypted_content` だけが残り、`id` と `summary` は落ちる。接続先が `id` なしを受け付けるかは、実物でしか確かめられない。

### 大きさ・起動・RSS（測定）

同じ小さなプログラム（`genai/size`）を 2 回ビルドして比べた。どちらも `log10-host` のワイヤと、a2a と同じ構成の reqwest（TLS つき）を使う。片方にだけ genai を足した。release の設定はリポジトリと同じ（`z`、LTO、`strip`）。`genai/measure.py` で、2 つを交互に 60 回ずつ動かした（順番も毎回入れ替えた）。「要求」の行は、ローカルの模擬サーバーへの要求 1 回を含む。メモリは、プロセスが自分で読んだ最大のワーキングセットで、RSS の近似である。

| | genai なし | genai あり | 差 |
| --- | --- | --- | --- |
| 実行ファイル | 1,984,512 | 3,001,856 | **+1,017,344（0.97 MiB）** |
| 起動の中央値（何もせずに終わる） | 24.2 ms | 23.9 ms | ばらつきの中（四分位は 20〜37 ms） |
| 最大のワーキングセット、起動だけ（中央値） | 4,618,240 | 4,648,960 | +30,720 |
| 同、要求 1 回（今のワイヤと genai、中央値） | 5,738,496 | 6,131,712 | +393,216 |

実行ファイルは 2 MiB の枠に入る見込みである。RSS と起動時間の関門は、本物の `log10 exec` で測り直す。ほかのビルドと Why3 が動いている中で測ったので、時間は粗い。

### 形式ごとの見立て（決めるのは P10 の関門）

| 形式 | 見立て | 根拠 |
| --- | --- | --- |
| Anthropic | 通る見込み | 本文の違いは 0。関門 2 は今の Anthropic の試験と同じ見方で通る。キャッシュの使用量も残る。関門 3・5・6 は未確認 |
| chat | 落ちる見込み | `cache_control` を送れない。切れた引数の再送が壊れる。DeepSeek のキャッシュの使用量が落ちる。`[DONE]` のない完了を読めない。バイト列の前置きも保てない |
| Responses | このままでは落ちる | 本文の形と推論の `id` が違う。切れた引数が二重に符号化される。#349 を再現した（終わりの検査で防げる見込み）。バイト列の前置きも保てない |
| 埋め込み（OpenAI 互換） | 使える見込み | 模擬サーバーと往復した（`wire embed`）。**ベクトルは届いた順のままで、`index` の順に並べない**（逆順の応答で確かめた）。P8 は `index()` で並べ直し、件数と番号の重なりを確かめる。`usage` のない応答は断る。空の鍵は通った（`Authorization: Bearer ` を付けるのはソースで確かめた） |

**実測のばらつき（関門 5）：未測定。** 実際の接続先、鍵、費用の許可が要る。形式ごとに 2026-11-24 の課題を 3 回ずつ、今の実装だけでくり返し、キャッシュ率・入出力トークン・正答のばらつきを取る。

### `preserve_order` の新しい場合（測定）

kernel のハッシュ（`canonical` を通るもの）ではなく、要求に新しい場合が1つあった。`size keys` で、同じ要求を genai なしと genai ありのビルドで作った。`cache_key`（`model/encode.rs:237`）は、道具の JSON を並べ替えずにハッシュする。

```
genai なし  prompt_cache_key=9e3187eb…  tools=[{"description":"d","name":"t","parameters":{"properties":{"a":{},"z":{}},…
genai あり  prompt_cache_key=74f86365…  tools=[{"type":"function","name":"t","description":"d","parameters":{…"properties":{"z":{},"a":{}}}}]
```

同じセッションを、この機能が有効なバイナリと無効なバイナリで続けると、`prompt_cache_key` も道具のバイト列も変わり、キャッシュが外れる。ログのハッシュへの影響は見つからなかった。今のビルドでは、調べた `log10`・`log10-gui`・`log10-bench`・`log10-host` のどれでも有効でない（Windows）。受け取った引数も `Value::to_string()` で書き直してログに入れる（`model/sse.rs:65-74`）ので、鍵の順が機能によって変わる（ソース）。

## P0b：mistral.rs 0.8.1

commit `9397956728e6508d1c7a288043161ad1d70b658f`、MIT、Rust 1.88 以上。

### ビルド（Windows、CPU）

- 依存は `swagger-ui` を切って 536 crate（Windows、ビルドの依存を含む）。**C のコードを含む**：`aws-lc-sys`（hf-hub と reqwest の rustls から）、`ring`、`onig_sys`（tokenizers から）。`cmake` crate もビルドの依存に入る（`aws-lc-sys` から）。
- **測定：最小のサーバー（会話と埋め込みの2つのルート、CPU、`z`・thin LTO・`strip`）は 17 分 15 秒でビルドでき、28,374,016 バイト（27.1 MiB）だった。** `cargo build --release -j 4` で、ほかのビルドと並んで動かした時間である。fat LTO と codegen-units=1 は試していない。モデルの引数なしで起動し、使い方を出して終わることだけを確かめた。モデルの読み込みと、サーバーへの要求は試していない。
- 要るのは Rust と MSVC の C/C++ のツール（Windows SDK を含む）である。CMake と NASM は PATH になく、なくても通った。`aws-lc-sys` は、NASM がないと、ビルド済みのオブジェクトを使った（ビルドの出力で確かめた）。
- 標準のルーター（`mistralrs_server_router_builder.rs`）は、認証がなく、CORS はどのオリジンも許し（指定しない時）、`/re_isq`・`/v1/models/unload`・`/v1/system/info` なども開く。使わずに、会話と埋め込みの2つだけを自前の axum に載せ、トークンを確かめる。

### 埋め込みのモデル（ソース）

- **embeddinggemma-2 の GGUF は読めない見込み。** GGUF の構造の一覧（`mistralrs-core/src/gguf/mod.rs:16-33`）に gemma がない。`from_value`（同 39〜43 行）は、一覧にない名前を誤りにする。ファイルの構造は `gemma-embedding2` である。ファイルを読ませる試験はしていない。
- embeddinggemma-2 の safetensors も、対応するローダーがない（構造は `EmbeddingGemma2Model`）。自動で選べるのは `Gemma3TextModel`（embeddinggemma-300m）と `Qwen3ForCausalLM` だけである（`pipeline/loaders/embedding_loaders.rs:100-108`）。
- embeddinggemma-300m と Qwen3-Embedding のローダーはある。`model_id` に手元のフォルダを渡せば、ファイルは手元から読む（`pipeline/hf.rs:238`・`288`）。ネットワークなしのセルで全部が動くかは試していない。
- **OpenAI 互換の `/v1/embeddings` がある**（`mistralrs-server-core/src/embeddings.rs:58-65`、ルートは `mistralrs_server_router_builder.rs:217`）。応答には genai が求める `model` と `usage` がある。**`dimensions` を渡すと断る**（`embeddings.rs:77-81`）ので、次元を切り詰めるなら Host で行い、正規化し直す。

実際の試験に要るもの（Hugging Face の公開の情報、2026-12-02。重みは落としていない）：

| ファイル | 大きさ（バイト） | 許諾 | 使えるか |
| --- | --- | --- | --- |
| `unsloth/embeddinggemma-2-GGUF`（`031f0d4`）の `embeddinggemma-2-UD-Q4_K_XL.gguf` | 175,673,856 | apache-2.0、承認なし | 0.8.1 では読めない見込み。配布ページには llama.cpp の例がある（最低の版は書かれていない。試していない） |
| `google/embeddinggemma-300m`（`57c266a`）の `model.safetensors`、`2_Dense` と `3_Dense` の `model.safetensors`、`tokenizer.json`、設定のファイル | 1,211,486,072 ＋ 9,437,272×2 ＋ 33,385,008 ＋ 設定 | **gemma、手動の承認が要る** | ローダーはある。**log10 が自動で落とすことはできない** |
| `Qwen/Qwen3-Embedding-0.6B`（`97b0c61`）の `model.safetensors`、`tokenizer.json`、設定のファイル | 1,191,586,416 ＋ 11,423,705 ＋ 設定 | apache-2.0、承認なし | ローダーはある。前置きの扱いと精度は未確認 |

embeddinggemma-2 には、問いだけでなく**文書の前置きもある**（配布ページ）。問いは `task: search result | query: …`、文書は `title: … | text: …`（題がなければ `none`）。平均のプーリングで、768 次元を 128・256・512 に切り詰められる。§6.4 には問いの前置きしか書かれていない。

### セルの中の受け口（測定）

`log10-cell` の写しに試験を1つ足し、本物の `enter` と `egress_pipe` を使った。権限は一時フォルダの中だけに付け（`trust` は使わない）、プロファイルは最後に消した（どちらも `Ok`）。プロファイルの登録は、今のセルと同じく、利用者ごとの状態である。ループバックの例外、ファイアウォール、マシン全体の設定は変えていない。エンジンの代わりに小さなプログラムを動かした（メモリ 512 MiB、プロセス 1 つまで）。

| 道 | 結果 |
| --- | --- |
| Host からセルのループバックへ | **つながらない**（時間切れ）。セルの中からはつながる |
| Host からセルが作ったパイプへ | つながる（`\\.\pipe\Sessions\1\AppContainerNamedObjects\<コンテナの SID>\p0-engine`） |
| セルが Host のパイプ（`egress_pipe`）につなぎ、Host がそこへ送る | つながる。1,000 往復で 66 ms。相手の PID はセルのものだった |
| 標準入出力 | つながる |
| セルから Host のループバックへ（隔離の確認） | つながらない（時間切れ） |

**E8：隔離を弱めずに、名前付きパイプでつなげる。**

- 今の受け口（`egress_pipe`）を使うなら、Host がパイプを作り、セルの中のエンジンがつなぐ。パイプにはそのセルだけが入れ、相手の PID も確かめられる。HTTP には、Host がパイプへ運ぶ通信が要る。同時の要求には、パイプを複数作る。
- セルがパイプを作る形なら、reqwest の `windows_named_pipe`（0.13.5 の `async_impl/client.rs:1846`）をそのまま使えるはずである（試していない）。この場合は、名前を先に取られないことと、相手の PID の確認が要る。
- **足りない口が1つある。** 設計のエンジンのセルは `home/models` を読むだけである。今の公開の API では、`trust` がフォルダに Modify を付け、親のフォルダにも ACE を足す（`windows/mod.rs` の冒頭の説明）。試験では、読み取りと実行だけを手で付けた。P12 には、読み取りだけのフォルダを渡す口が要る。
- Linux でも、外へ出る口は Host のソケットだけなので、Host へつなぐ向きなら同じ形にできる見込みである（`linux/mod.rs` から推測）。
- 試したのは受け口だけで、エンジンとモデルは動かしていない。Linux と macOS も試していない。

## 試していないこと

iOS と macOS のビルド、Android のリンクと実機、実際の接続先、関門 3〜6 の残り、エンジンでのモデルの読み込みと、セルの中でのエンジンの実行。

## P12 の最初の試験（2026-12-02、llama.cpp）

E3 の決定（エンジンを llama.cpp に替える）を受けた試験。重みは落としていない。

- **`llama-cpp-2` 0.1.161（crates.io の最新）の llama.cpp は、R2 の2つのモデルの構造を持たない**（ソース）。`llama-cpp-sys-2-0.1.161/llama.cpp/src/llama-arch.cpp` にあるのは `gemma-embedding` と `lfm2` までで、`gemma-embedding2`（embeddinggemma-2 の GGUF）と `lfm3`（LFM3、Hugging Face の GGUF の構造）がない。どちらも、束縛の `main` が指す llama.cpp（`cd959ba`、未公開）にはある。所有者の判断が要る：git の rev で `main` を使う（llama.cpp ごと大きなソースを落とす）、0.1.162 を待つ。
- **エンジンは Windows で作れた**（測定）。要るのは MSVC の C/C++ と、Build Tools に入っている CMake 3.31（`CMAKE` で指す）と libclang（`LIBCLANG_PATH`）。新しく入れたものはない。`opt-level 3`・thin LTO で 7 分 47 秒、4,857,856 バイト（CPU、OpenMP なし）。CMake は `-j 4` を守らず `cl.exe` を 16 個まで並べたので、`CMAKE_BUILD_PARALLEL_LEVEL=4` を付けて作る。
- **エンジンをセルの中で動かし、Host のパイプでつないだ**（測定、`crates/log10-local/tests/cell.rs`）。`home/models` に読み取りと実行だけを付けたセル（新しい `trust_read`。親のフォルダの ACL は変えない）で、llama.cpp が起動し、パイプの相手の PID がエンジンのものだった。正しいトークンの `/health` は 200、違うトークンは 401、ファイルのないモデルは 400。標準入力を閉じると 0 で終わった。権限とプロファイルは、試験の後に消えた。
- `log10-local` は、log10 の workspace に入れず、自分の workspace と Cargo.lock を持つ。入れると `cargo test --workspace`（CI）に C のツールチェーンが要るようになるため。
- **genai から、Host の中継とパイプを通って、セルの中のエンジンまで届いた**（測定、`log10-genai` の `genai_reaches_the_engine_in_its_cell`）。`GenaiEmbed` の `local` 接続の要求に、エンジンが「モデルのファイルがない」と答えた。違うトークンは断られた。

### 本物の推論（2026-12-02、所有者の承認のあと）

- **束縛は git の rev に固定した**：utilityai/llama-cpp-rs `feebf11b8f06f7bdac44a101bc226cb785920b66`（`llama-cpp-2` 0.1.162、llama.cpp の submodule は `cd959ba`）。cargo の git の checkout は、llama.cpp の `tools/ui` の深いパスで Windows の 260 文字を超えて失敗した。機械全体の設定（`LongPathsEnabled`、git の `core.longpaths`）は変えず、エンジンを作る時だけ `CARGO_HOME=C:\ch` を使って短くした。2 回目からの作り直しは 9〜16 秒。
- **重みは R2 から落とし、大きさと sha256 を確かめた**（`download_the_r2_models`、置き場は repo の外 `C:\Users\mosim\log10-models-test\models`）。`embeddinggemma-2-UD-Q4_K_XL.gguf` 175,673,856 バイト、`LFM3-1.7B-Q5_K_M.gguf` 1,258,663,200 バイト。
- **読み取りだけのセルの中で、パイプ越しに本物の推論が通った**（測定、`the_local_models_answer_from_their_cell`、約 10 秒）。埋め込みは 768 次元で長さ 1。256 次元に切った行（`native = 768`）も長さ 1 に直っている。問いと文書の前置き（models.toml）で違うベクトルになり、猫の問いには猫の文書が株の文書より近い。LFM3 の chat は、genai の `GenaiModel`（Chat 形式）から呼んで「Paris」を含む答えを返した。
- **使わない時は止まる**（測定、`genai_reaches_the_engine_in_its_cell`）。エンジンは最初の要求で起き、`idle`（試験では 1 秒）要求がなければセルごと止まり、次の要求でまた起きる。最初は止まらなかった。genai（reqwest）が使い終わった接続を手元に取っておくため、中継には「開いている接続」に見えていた。エンジンを 1 接続 1 要求（`keep_alive(false)`）にして直した。ループバックでつなぎ直す費用は小さい。
- **LFM3 の使用条件（LFM Open License v1.0）**：再配布はできる（使用条件の写しと通知を残し、変えたファイルにはその旨を書く）。商用の利用は、年の売上（関連会社を含む）が 1,000 万ドル未満の者にだけ許される。それ以上は使用条件の外。ちょうど 1,000 万ドルの扱いは文面からは決まらない。非営利の研究は除かれる。log10 の既定の目録には入れていない（目録は R2 の manifest から読み、log10 には書き込んでいない）。

## P10 の関門の結果（2026-12-02、模擬の接続先）

`crates/log10-genai/src/gates.rs`。同じ要求と同じ応答を、今のワイヤ（`HttpModel`）と `GenaiModel` に与えて比べる。

| 関門 | Anthropic | chat | Responses |
| --- | --- | --- | --- |
| 1 同じ要求 | **通る**（本文の違い 0。今の符号化の `messages` を、生のブロックのまま genai に渡す） | 落ちる（呼び出しだけの発話の `content`、空の `reasoning_content`、切れた引数の二重の符号化、OpenRouter の Anthropic の `cache_control` 3 か所） | 落ちる（利用者の本文の形、`type`、推論の `id`、切れた引数） |
| 2 前置き | 通る | 通る（要素ごと。配列の外の欄も同じ） | 通る |
| 3 場面 | 通る範囲：本文・推論・並列の呼び出し・使用量・`message_stop` の前の切断・429 と `retry-after`・誤りの出来事。未確認：取り消し、時間切れ、接続の使い回し、`min_reasoning`、道具の検索の往復 | 落ちる（`[DONE]` のない完了が誤りになる） | 落ちる（推論の項目の `id` が消える）。#349 の切断は誤りにできた |
| 4 使用量 | 通る | 落ちる（DeepSeek の `prompt_cache_hit_tokens`） | 通る |
| 5 実測 | 未測定（鍵と費用の承認が要る）。`log10-bench run --wire alternate` を足した | 同左 | 同左 |
| 6 大きさ | 実行ファイルの増分 0.97 MiB（P0a の小さなプログラム）。`exec` の RSS と起動は未測定 | 同左 | 同左 |
| 7 依存 | 通る（`log10-genai` の 5 つのターゲット。`host` あり・なし。C のコードなし） | 同左 | 同左 |

**どの形式も既定は替えない。** chat と Responses は関門 1 で落ちる（E1・E9 により自前のワイヤが残る）。Anthropic は関門 5 と、関門 3・6 の残りが済んでいない。Anthropic では、genai が受け持つのは送信とストリームの読み取りだけになる（本文は今の符号化のまま）。

**見つけた欠陥（直した）。** genai は `serde_json` の `preserve_order` を有効にする。`log10-genai` と `log10-bench` が workspace に入ったので、まとめてビルドすると `log10-host` にもこの機能が入り、要求の本文、`prompt_cache_key`、記録する引数の鍵の順がビルドによって変わっていた。本文・`cache_key`・引数を、鍵を並べて書くようにした（機能が無効の時の今のバイト列と同じ）。
