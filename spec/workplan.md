# log10 再設計の作業計画（2026-11-11）

設計の正本は [design.md](design.md) である。この文書は、それを実装する作業の単位、担当、依存、受け入れ条件を定める。
この計画だけを読めば、どのセッションでも続きを始められるように書く。

## 1. 担当の決め方

所有者の指示（2026-11-11、最新）：難しい作業は Opus 5.5、実装は Sonnet 5.5、非常に簡単な作業と Why3 の証明は OpenCode Go の DeepSeek V4.1 Flash が行う。Fable 5.2 は使わない。進行役はこのセッション（Opus 5.5）が務める。

| 担当 | 仕事 | 呼び方 |
| --- | --- | --- |
| Opus 5.5 | 難しい作業：安全に関わる実装（セル、出口）、調査が主の試作、レビュー、Why3 の命題 | Agent ツール（effort medium） |
| Sonnet 5.5 | 実装と移植、修正 | Agent ツール（effort medium） |
| DeepSeek V4.1 Flash（OpenCode Go） | Why3 の証明、試験と lint の実行、ログの要約、棚卸し、機械的な編集 | `opencode run --model opencode-go/deepseek-v4.1-flash` |

Qwen は使わない（所有者、同日）。

規則:

- effort を上げる前に、試験とビルドで確かめる。失敗した単位だけを high でやり直す。
- 依存が一本道の作業は分けない。1つの文脈に収まる作業も分けない。
- 同じファイルを2つの担当が同時に書かない。
- 各単位は、実装した担当とは別の文脈でレビューする。High が0になるまで直す。
- 途中で見つけた欠陥は、その単位と無関係でも根本から直す。

## 2. 共通の受け入れ条件

すべての単位に当てはまる。

- `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test` が、その単位の crate で通る。
- 新しい crate は `[lints] workspace = true` を持つ。lint を緩めない。`unsafe` は `log10-cell` の中だけ。
- 依存の向きは `log10-proto` ← `log10-kernel` ← `log10-host` ← `log10` の一方向とし、`log10-cell` は `log10-host` からだけ使う。
- 報告は 50 行以内：ファイルと行数、公開 API、試験した性質、3つのコマンドの最終行、設計からの逸脱、設計の誤りや不足。
- コミットは所有者が指示した時だけ行う。
- この PC では `C:\Users\mosim\AndroidStudioProjects` に以前の Codex サンドボックスが付けた「低い整合性レベル」の継承ラベルがあり、リポジトリの `target/` で作った実行ファイルは低い権限で動く（`%TEMP%` に書けず、Git Bash は起動に失敗する）。所有者の指示（2026-11-12）でラベルを Medium に戻した。戻るまでは、試験を `CARGO_TARGET_DIR` をリポジトリの外に置いて走らせていた。

## 3. 作業の単位

状態の欄は、この文書を更新して保つ。

| ID | 内容 | 担当 | 依存 | 状態 |
| --- | --- | --- | --- | --- |
| W0 | workspace の lint と `clippy.toml` | — | — | 済 |
| W1 | `log10-proto` と `log10-kernel` | Opus | W0 | 済（本番 1,389 行、試験 965 行。レビューで High 2・Medium 4・Low 5） |
| W1b | kernel の追補とレビューの修正（前半） | Sonnet | W1 | 済（指摘10件を修正、試験 37 件合格） |
| W1c | kernel の追補（後半）：Result の表示欄、`<env>` をログに記録、Observation の Source の整理、Usage に推論トークン。host の呼び出し元も直す。W3 の穴：新しいジャーナルや blob の rename の後に親ディレクトリを fsync（Unix）。W4 の blob の表を廃止 | Sonnet | W1b、W3、W4 | 済（新しい 4 crate で試験 83 件合格） |
| W2 | `log10-host` の骨組み | Sonnet | W1 | 済（本番 約 235 行） |
| W3 | 保存（ジャーナルと blob） | Sonnet | W2 | 済（本番 約 245 行。workspace の rust-version を 1.89 に上げ、例外の allow を削除） |
| W4 | モデル接続 | Sonnet | W2 | 済（本番 約 1,350 行、試験 18 件合格。ring なし。実 API では未検証） |
| W5 | セル内の道具 | Sonnet | W1 | 済（本番 約 870 行、定義 1,437B、試験 20 件合格。Linux・macOS と PowerShell の代替経路は未検証） |
| W6 | セッションの actor とループ（圧縮後も `<env>` を先頭に固定） | Sonnet（Opus がレビュー） | W1c、W3、W4、W5 | 済（本番 約 1,100 行、試験 77 件合格。レビューで High 2・Medium 5・Low 6） |
| W6b | W6 の修正：レビューの指摘、Builder とモデルを Admin で記録、途中の文字とターン終了のイベント、セッションをメモリに保つ、system の上限を 1,100B に | Sonnet | W6 のレビュー | 済（13件中12件。試験 97 件合格。残り：cell に `Shell::name()` を足して `env_text` のシェル名の判定を直す） |
| W7 | `log10 exec`（headless）。bin は `crates/log10` | Sonnet | W6 | 済（本番 約 430 行、試験 12 件、release 2.95MB、ピーク RSS 約 650 万バイト。実際のモデルでは未実行。残り：Partial を取りこぼした時に最終の本文を表示する） |
| W8 | pi との比較の実測（OpenRouter の `meta/muse-ember`、pi 0.73.1。キーはチャットでだけ受け取り、ファイルに書かない） | Sonnet（実行。キーを外部の OpenCode に渡さないため）、Opus（判断） | W7 | 1回目済（5課題×3周。解決 15/15 同士、要求 78 対 73 で不合格、要求あたり入力は pi の 75% で合格、費用は pi の 70%、キャッシュ読み 84% 対 61%）。**W8b の後の測り直しで 3 条件とも合格**：解決 15/15、要求 69 対 pi 73、要求あたり入力は pi の約 70%、費用 $0.0080 対 $0.0114、glob→read の連鎖と MSYS パスの無駄は消滅。残り：`<env>` に使える処理系の名前（Windows の `py` など）を書く、出力は pi より約 29% 多い（推論を含むためと見られるが内訳は未取得） |
| W8b | 実測からの修正：既定の道具を read・edit・write・bash にし grep・glob は任意に、MSYS パスの受け入れとエラー文に作業領域、read にディレクトリを渡すと一覧、`Shell::name()`。host 側（Builder の道具の選択、`env_text`、plain 表示の最終本文）は W12 の後。その後 W8 を再測 | Sonnet | W8、W12 | 済（既定の道具の定義 1,437B → 969B、coding の system 1,002B、lead 1,416B、release 3.07MB）。W8 の測り直しを実行中。注意：`compaction_happens_before_the_new_message_so_the_model_reads_it_verbatim` が並列実行で1度落ちた（不安定。W12c で原因を直す） |
| W9 | Linux のセルと出口（実機の試験は後で Docker で行う。今は Linux 向けの `cargo check` まで）。前半はセル、出口のプロキシは W6 の後に W9b として host に作る | Opus | W5 | 前半済（本番 約 1,250 行、Windows で試験 32 件合格、Linux の x86_64・aarch64 で clippy 通過。実機では未実行） |
| W9b | 出口のプロキシ（host。許可 → DNS 1回 → IP 固定 → 内部アドレス拒否、Unix ソケットと名前付きパイプの受け口）と、helper の起動口を bin に足す | Opus | W6b、W9 | 未着手 |
| W9c | Linux のセルの追補：git worktree の common-dir、存在しない保護対象（事前作成と実行後の隔離）、cgroup v2・rlimit、`enter` の時間制限、転送の接続数の上限、AppArmor プロファイル | Sonnet（Opus がレビュー） | W9 | 未着手 |
| W10 | Windows の AppContainer 試作 | Opus | — | 済（条件つきで採用。設計 3.2。外部に付けた ACE とプロファイルは削除を確認済み） |
| W10b | Windows のセルの実装：導入時の能力 SID への一度きりの付与、セッションごとのコンテナと作業領域への M、名前付きパイプの出口、セル内の TEMP・CARGO_HOME・MSVC の環境、プロファイル配下の作業領域の不具合の原因調査 | Opus | W10、W6 | 済（本番 約 1,470 行、試験 38 件、結合試験 14 項目合格、後始末を 15 経路で確認。設計 3.2） |
| W10c | Windows のセルの追補：作業領域にセッションの間だけ Low ラベル、`<env>` に git（reftable）と PowerShell（絶対パス）の注意、`C:\Users` への管理者の一度きりの付与の検証、worktree、MSVC を使う実際のビルド、`Shell::name()`（W6b の残り） | Sonnet（Opus がレビュー） | W10b | 未着手 |
| W11 | TUI | Sonnet | W7 | 済（本番 約 1,170 行、試験 26 件。端末での実動作は未確認。host の不足：Result の本文を読む口、モデルの切り替え、セッションの一覧と再開） |
| W12 | 指揮（`spawn`、スケジューラ、注意の列、きっかけ、A2A の対応づけ） | Sonnet（Opus がレビュー） | W6 | 済（本番 約 2,950 行で目標超え。新しい crate 全体で試験 154 件合格。`a2a-lf` 0.4.2。予定とファイル監視のきっかけは未実装。レビューで High 4・Medium 6・Low 5） |
| W12c | W12 の修正：レビューの指摘 15 件、`conductor/mod.rs` の分割と削減、不安定な試験の原因 | Sonnet | W12 のレビュー | 済（15 件すべて修正。最大のファイルは 755 行。削減の目標は未達で +53 行。不安定な試験の原因は試験用フォルダの名前の衝突で、100 回失敗 0） |
| W16h | ツール系の穴探し（所有者の指示）：cell・catalog・MCP・HostTool・符号化・派遣の経路 | Opus | W16 前半、W12c | 済（High 3：一時ファイル名の予測でリンク経由の外部上書き〔再現〕、ジャンクション経由の脱出〔再現〕、Linux で `.git` ごと差し替え〔推定〕。Medium 5、Low 3、つまるところ 5）。セル側は Opus が修正中、一覧・MCP 側は W16 後半で修正 |
| W12d | 予定（cron）とファイル監視のきっかけ、費用の計算。Why3 の「承認」と `brief` のモデルを新しい kernel に合わせて凍結し直す | Sonnet（Why3 の命題は Opus） | W12c | 未着手 |
| W12b | A2A の外部接続：`a2a-server-lf` で log10 を A2A エージェントとして公開、`a2a-client-lf` で外のエージェントへ委任 | Sonnet（Opus がレビュー） | W12 | 未着手 |
| W16 | 大量の道具と MCP：見せ方の 3 段階、道具の配列を固定したままの読み込み（Anthropic は `defer_loading` と `tool_reference`、他は橋渡し）、一覧と BM25 の検索、`rmcp` による MCP、見せた道具だけを実行、CLI と TUI での道具の選択、組み込むアプリ向けの道具登録 API（`ToolProvider`）。設計 3.4「大量の道具と MCP」 | Opus（所有者の指定） | W12c | 前半済（本番 約 1,050 行。500 個の道具でも Anthropic 形式の数える分は 1,478B で一定、他の形式は 1,782B で一定。`rmcp` 3.9.0 は stdio だけ。既存の欠陥：Anthropic の道具が `input_schema` でなく `parameters` で送られていたのを修正）。後半も済（session・actor へのつなぎ込み、`Admin::Loaded`、`ends_turn()`、グループの掘り下げ、打ち間違いの自動読み込み、穴探しの 8 件。新しい crate 全体で試験 259 件合格。残り：MCP の長い結果の全文が作業領域の外にあり `read` で読めない、指揮の子に host の道具を渡していない、`tool_reference` は実 API で未検証） |
| W18 | 大量の道具のベンチマーク（所有者の指示）：`crates/log10-bench`。30・300・1,000 個の合成の道具（名前の重複、同義語、日本語を含む）、約 35 の課題、全部常時・探して使う・グループの掘り下げが要る場合の比較。実験は W16 後半の後。問題は穴探し（W16h）の指摘と合わせて直す。既存の自作ベンチマークもこの crate にまとめる（所有者の指示）：W8 の pi との比較を `log10-bench coding` に、メモリ使用量の計測を `log10-bench rss` に移す | Sonnet（作成）、進行役（実験と判断） | W16 | 1 回目の実験済（Muse Ember、費用 約 $1.62）。解決率 direct/探して使う：30 個 98%/90%、300 個 95%/88〜90%、1,000 個 92%/85%。1 課題の入力は 300 個で 140k→17k、1,000 個で 453k→23k トークン。最多の失敗は「一覧に見えた名前を読み込まずに `tool_call` して拒否され続ける」。coding は pi に対し 3 条件とも合格。rss は契約内だが 9.8MB 台の単発あり。Opus の修正は済（名前の完全一致で暗黙に読み込み「先に探せ」の拒否を廃止、`direct_budget` 24KB で小さな一覧は全部常時、一覧の案内 105B、「合う道具がなければそう言う」を共通文に、MCP の長い結果を作業領域へ、不安定な試験 2 件の原因を除去〔負荷下 40 回失敗 0〕、起動時の DLL の遅延読み込みでピークのメモリ 6.7MB→4.7MB〔`--version`〕・7.3MB→5.3MB〔`exec --dump-request`〕）。3 回目（計測の修正後、費用 約 $0.42、累計 約 $2.0）：解決率は 30 個で既定（auto＝全部常時）98%、300 個で direct 95%・auto 90%・groups 98%・deferred 85〜92%、1,000 個で auto 92%・groups 92%・deferred 88%。「先に探せ」の拒否は消滅。グループの説明を残した小さな一覧（groups）が最も良く、既定をそちらに寄せるかは次の課題。残る失敗：使える道具がない課題で無関係な道具を呼ぶ（5 件）、引数の誤りの繰り返し。rss は `--version` 4.70MB、`exec --dump-request` 5.39MB（中央値） |
| W16b | 道具の利用者側の操作：CLI の `--tools`・`--mcp`、設定ファイルの見せ方、TUI の `/tools`（一覧と切り替え）・`/use 道具名`（その会話で読み込む）・`/mcp add`（設定のハッシュを承認） | Sonnet | W16 | 未着手 |
| W17 | zenist_todo の移行：`log10-core`・保存した `log10-std` から、`log10-kernel`・`log10-host` と `ToolProvider` へ。アプリの道具は少数を direct、残りを deferred | Sonnet（別セッション、zenist_todo のリポジトリ） | W16、W16b | 未着手 |
| W19 | 新しい Core・Std の公開（所有者の指示、2026-11-12）：`log10-proto`・`log10-kernel`・`log10-host`・`log10-cell`（と `log10`・`log10-bench`）をコミットして main に直接プッシュし、Git のタグ（`v0.1.0`）を付ける。crates.io には公開しない。条件：W18 の修正と再測の完了、4 crate の別文脈の最終レビューで High 0、fmt・clippy・試験 3 回で失敗 0、禁止の暗号ライブラリが依存にないこと、キーがリポジトリのどこにもないこと | 進行役 | W18 の修正と再測 | 最終レビュー済（判定：条件つき。High 1：出荷する `log10` が OS の境界も承認もなしにシェルを実行する。Medium 4、Low 6、パッケージ 2〔bench も一緒にコミットすること、版を 0.1.0 に〕）。修正済（`--no-sandbox` なしでは read だけ、ありなら TUI・host は書き込みとシェルのたびに確認、exec はフラグを同意として記録。セルの道具も判定と Grant の redeem を通る。M1〜M4・L1〜L4、版 0.1.0、README。試験 3 回とも 274 件合格、禁止の暗号ライブラリなし）。**公開済（2026-11-12）**：コミットを main にプッシュし、タグ `v0.1.0` を付けた。新しい crate の試験 307 件合格、実際のキーはリポジトリに 0 件 |
| W13 | GUI（殻、view、フリート表示） | Sonnet（Opus がレビュー） | W12 | 未着手 |
| W14 | Why3 のモデルと半自動の証明 | Opus（命題）、DeepSeek（証明と棚卸し） | W1b | 30 件中 23 件を証明済み（cvc5、z3 は予備、`axiom`・`admit` 0）。未証明は 7 件: `nested_labels_tighten_next`・`outside_allow_needs_rule`（判定単調性の補題がタイムアウト）、`budget_never_exceeded`・`starts_within_budget`（sched の step 不変条件が未完）、`layer_single_pass_equiv`、`sched_complete_no_new_orphans`、`project_resultsFor_equiv`。残りを補題に分けて回す |

並べて進められる組:

- W1 の後：W1b、W2、W5。
- W2 の後：W3 と W4（別のディレクトリ）。
- W5 の後：W9 と W10（別のファイル）。W6 以降と並行できる。
- W1b の後：W14。ほかの単位と独立に進められる。

## 4. 各単位の詳細

### W1 `log10-proto` と `log10-kernel`（Opus）

- 設計：3.3、3.6、3.7、3.9。
- 成果物：型だけの proto。純粋な kernel（entry、log、project、taint、policy、grant、mandate、batch、sched、attention）。
- 受け入れ：性質試験で、投影の前置の単調性、規則の追加で緩まないこと、委任状の順序の推移性、予算と同時実行数の上限、並列の組が順序を保つ分割であること、を確かめる。
- 規模：本番 3,000 行以下、試験 1,500 行以下。

### W1b kernel の追補（Sonnet）

W1 の後に設計へ足した4点を入れる。

- 再起動の規則：`recover(entries)` が、Result のない呼び出しを「やり直す」か「結果不明として閉じる」に分ける（3.3）。
- Result に「モデル向けの本文」と「画面向けの表示」を持たせる（3.4）。投影は本文だけを使う。
- 計画のタスクに `tier`（lead / work / scout）を足す（3.9）。
- 圧縮の閾値：`min(窓の75%, 料金の段の境界)` を返す純関数（3.4）。
- W1 の別文脈レビュー（Opus）で出た指摘の修正。設計 3.3 の「W1 で決めた解釈」に合わせる。
- 受け入れ：各点に性質試験か単体試験を1つ以上。

### W2 `log10-host` の骨組み（Opus）

- 成果物：`Cargo.toml`（依存を決める）、`lib.rs` のモジュール宣言、ポートの trait（`Store`、`Model`、`Cell`、`Egress`）、エラー型。中身は空でよい。
- 目的：W3 と W4 が同じファイルを触らずに並べて進められるようにする。
- 受け入れ：ビルドと clippy が通る。非同期の実行系はtokio の current_thread にする。

### W3 保存（Sonnet）

- 設計：3.3（Log）。
- 成果物：追記だけの JSONL ジャーナル、内容ハッシュで引く blob、単一の書き手のロック、起動時の連鎖の検証。
- 持たないもの：台帳、チェックポイント、層、cold 圧縮、後方互換の読み取り。
- 受け入れ：書き込みの途中で切れたジャーナルを開くと、最後の完全な行までが読める。同じ場所を2つ目の書き手が開けない。

### W4 モデル接続（Sonnet）

- 設計：3.4（推論、プロバイダの制約、前置）。
- 成果物：Anthropic、OpenAI Chat、OpenAI Responses の3形式。SSE、再試行、使用量の正規化。
- 押さえる点：
  - 500・502・504 と接続の切断も再試行する。
  - Responses の暗号化された推論項目を捕捉して再送する。
  - `tool_choice` の `any` と `tool` を送らない。推論を切れないモデルに「切る」を送らない。
  - 全形式で並列呼び出しを要求する。
- 受け入れ：形式ごとに、要求 N のワイヤ上のバイトが要求 N+1 の前置であることを試験する。圧縮の要求が通常の要求と同じ関数で作られていることを試験する。

### W5 セル内の道具（Sonnet）

- 設計：3.4（道具）
- 成果物：`log10-cell` の中の道具の実行器。read、grep、glob、edit、write、bash。Windows と Linux の両方で動く。
- 押さえる点：
  - read は既定 2,000 行・上限 50KB で、切った時に `[lines a-b of N]` を返す。並列可。
  - grep と glob は `.gitignore` に従う。grep は文脈行の引数を持つ。
  - edit は失敗時に、最も近い候補の行番号と相違を返す。
  - bash は既定 120 秒の時間制限を持つ。長い出力は先頭と末尾を返し、全文をファイルに置く。
- 受け入れ：道具の定義の合計が 2.4KB 以下であることを試験する。各「直す点」に試験を1つ以上。

### W6 セッションの actor とループ（Opus）

- 設計：3.1、3.4、3.5、3.6、3.7。
- 成果物：Host の actor。コマンドを並行に処理し、話題ごとにスナップショットと差分を出す。ループ、並列の実行、圧縮（刈り込みと要約）、停止時の検証、`<env>`、Builder とプロンプト、同一プロセスと stdio のトランスポート。
- 受け入れ：
  - 模擬のモデルと模擬のセルで、1応答の複数の呼び出しが並列に動き、結果がモデルの並べた順に確定する。
  - 長い要求の処理中でも `cancel` が受理される。
  - 購読者が読まない時に差分を捨て、`Lagged` を出し、プロセスが終了しない。
  - system が 900B 以下である。

W4 からの引き継ぎ（W6 で直す）:

- `HttpModel` が内部に blob の表を持ち、プロセスの寿命の間増え続ける。`encode` には Store から本文を引く関数を渡し、表をなくす。
- `Event::Reasoned(u64)`（推論のトークン数）は kernel の `Usage` に推論の欄を足して統合する（W1c）。
- 推論の本文は画面向けには流れない。表示が要るなら、画面向けの差分を別の Event で流す。
- 3形式とも実際の API では確かめていない。W7 の後、実際のキーで各形式1往復を確かめる。

### W7 `log10 exec`（Sonnet）

- 設計：3.8。bin の名前は `log10`。
- 成果物：サブコマンドを明示する引数解析、headless の実行、`--dump-request`。
- 受け入れ：先頭の位置引数を課題文として解釈しない。課題文が User の Entry として入る。主プロセスの RSS が 1,000 万バイト以下である（`log10-bench rss` で測る）。

### W8 pi との比較の実測（Haiku が実行、Opus が判断）

- 目的：設計の受け入れ条件（3.4）を実測で判定する。
- 手順：同じ課題・同じモデルで、`log10 exec` と pi を走らせる。課題は小さいものを5つ選ぶ。要求数、要求あたりの入力、キャッシュの命中、出力、解決の可否を記録する。
- 合格：要求数が pi 以下、要求あたりの入力が pi の 105% 以下、解決率が pi 以上。
- 不合格の時：Opus が要求のダンプを読んで原因を特定し、該当する単位に戻す。
- 注意：API キーはディスクに書かない。ベンチマークのファイルはコミットしない。

### W9 Linux のセルと出口（Opus）

- 設計：3.2。
- 成果物：名前空間、`pivot_root`、読み取り専用の再帰 bind、seccomp、Landlock。出口プロキシ（許可 → DNS 1回 → IP 固定 → 内部アドレス拒否）。aarch64 の seccomp 表。
- 持たないもの：supervisor の多段の役割、バイト複製とハッシュによる view、層と着地。
- 受け入れ：セルの中から home の秘密が見えない、作業領域の外に書けない、プロキシ以外でネットに出られない、を試験する。Linux が要るので、Docker か WSL か CI で走らせる。

### W10 Windows の AppContainer 試作（Opus）

- 設計：3.2 の「未検証の最大のリスク」。
- 成果物：AppContainer と Job でプロセスを起こす最小の試作と、実測の報告。
- 測るもの：cargo・git・python・node・Git Bash が動くか。ツールチェーンへの読み取り ACE の付与にかかる時間。ループバックのプロキシに届くか（管理者権限なしで）。
- 受け入れ：「採用する」「条件つきで採用する」「採用しない」のどれかを、測った数値とともに報告する。採用しない場合は代替案を1つ示す。

### W11 TUI（Sonnet）

- 設計：3.8。
- 成果物：プロトコルのクライアントとしての TUI。イベントの流れを `select` で読む。カーソル移動のあるエディタ、下書きの保存、承認の表示、全シグナルでの端末の復帰。
- 受け入れ：ポーリングの周期が1つもない。ネットワークの呼び出しがイベントの経路にない。

### W12 指揮（Opus）

- 設計：3.9。
- 成果物：`spawn`・`send`・`recall`、依存の順の実行、報告の共有領域と型つきの報告、書き手ごとの git worktree、スケジューラの配線（予算、同時実行数、人間の1枠、429 での半減）、注意の列のまとめ、きっかけ（予定、完了、伝言、ファイルの監視）、lead の Builder。
- リーダーの文脈（設計 3.9「常時稼働と文脈の汚染」）：起きるたびに新しい回を始める。カーネルに純関数 `brief(state)` を足し、人の常設の指示とその承認の流れを作る。
- 受け入れ：
  - 模擬のモデルで 200 体の計画を動かし、リーダーの要求が2回で済む。
  - 途中で Host を止めて再開しても、完了済みのタスクをやり直さない。
  - 同じ作用の承認が1枚にまとまり、「この作戦」の答えが全子孫に効く。
  - 予算を越える要求が1つも送られない。
  - 模擬のモデルで 1,000 回起こしても、リーダーの要求の大きさが上限以下で増えない。
  - 完了した作戦、過去の回の本文、子の生の出力が、リーダーの要求に1バイトも入らない（`recall` を呼んだ回を除く）。
  - 外部で汚染された回の次の回が、印なしで始まる。
  - リーダーが常設の指示を直接書き換えられない。

### W13 GUI（Opus）

- 設計：3.10、3.9 の「表示」。
- 改訂（2026-11-12、所有者：「見た目は以前のまま、CLI と GUI を復活させて新しいほうに統合」）：Dioxus を残し、旧版の見た目を引き継ぐ。バブル図を復活させる（兄弟が数百を超えたら縮小）。計画は下の小単位に分ける。
- 成果物：`crates/log10-gui`（bin `log10-gui`）。旧版の視覚層（CSS、`ui/`、`.mjs`、`layout/`、`*_text.rs`、`theme.rs`、gui-state）の移植。Host とは `log10-proto` の JSONL だけ。
- 受け入れ：
  - Host を強制終了しても窓が残り、「再接続中」を示し、草稿が残る。
  - 1,000 体のフリートを描いても操作できる。
  - 殻のコードに `exit`・`unreachable!`・`expect` がない（lint が保証する）。
  - 旧版の home（`%LOCALAPPDATA%\log10`）に一切書かない。

小単位：

| 単位 | 内容 | 担当 | 状態 |
| --- | --- | --- | --- |
| G0 | 旧 GUI・旧 TUI の参照画像（`spec/gui-ref`）、`log10-gui` の骨格（Dioxus `=0.7.10`・tao 0.37・wry 0.57、cargo deny の禁止、clippy、MSRV 1.91） | Sonnet | 済（clippy -D warnings、MSRV 1.91 check、参照画像 `spec/gui-ref`。cargo deny は bans・licenses・sources が通り、advisories の 8 件は log10-host 側の rustls、tokio、rustix で未対応） |
| H1 | 既定 home を `%LOCALAPPDATA%\log10-agent` に、`config.json` と鍵ファイル（書き込み専用、表示もログもしない）。旧フォルダに書かない試験 | Sonnet | 未着手 |
| H2 | `ListSessions`、`SetProvider`、`SetKey`、`SetMode`、`AttentionItem.detail`、指揮を常に作る。proto の往復試験 | Sonnet（Opus がレビュー） | 未着手 |
| G1 | 殻の移植：視覚層、stdio の子プロセス、再接続、gui-state v3。Host を kill しても窓と草稿が残る | Opus | 未着手 |
| G2 | proto から作るデータ層：会話、承認、設定、パレット、プロジェクト。参照画像と画面ごとに突き合わせる | Opus | 未着手 |
| G3 | Fleet から作る指揮のバブル図。1,000 体でも操作できる | Opus | 未着手 |
| T1 | TUI の見た目の復元（2 行のクローム、灰・赤・橙だけ、ツール1行、パレット）。ratatui なし、RSS 10,000,000 B 以下 | Opus | 未着手 |
| P1 | `scripts/install.ps1`（`%LOCALAPPDATA%\Programs\log10-agent\`、スタートメニュー、旧版と並存、更新は再実行） | Sonnet | 未着手 |

### W14 Why3（Opus が命題、DeepSeek が証明、Haiku が棚卸し）

- 設計：5 の9つの不変条件。
- 成果物：`spec/why3/model` のモデルと命題のファイル。そのハッシュの一覧（`model/statements.sha256`）。補題のファイル。証明を回すスクリプト（`scripts/why3-prove.sh`）。
- 手順：
  - Opus が kernel の純関数を Why3 のモデルに写し、命題を書いて凍結する。
  - スクリプトが Docker の `log10-why3`（Why3・cvc5・z3）で全ゴールを走らせ（`split_vc`）、失敗したゴールごとに「ゴールとエラー」だけを DeepSeek に渡す。
  - Haiku が証明済み・未証明の棚卸しを出す。
- 受け入れ：`scripts/why3-prove.sh --strict` が未証明 0 で通る。`axiom`・`admit` がない。命題のハッシュが凍結時と同じである。

## 5. 進行役の手順

進行役は Opus 5.5 が務める。

1. この文書の表で、依存が満たされた「未着手」の単位を選ぶ。
2. 担当に、単位の節と設計の該当節を渡して実装させる。並べられる組は同時に出す。
3. 報告を受けたら、Haiku に3つのコマンドを走らせて結果を確かめさせる。
4. 別の文脈でレビューさせる。High が0になるまで直す。
5. 表の状態を更新する。設計と食い違った点は、設計か実装のどちらを直すかを決めて記録する。

## 6. 所有者の判断を待つ点

- W10 の結果が「採用しない」だった時の、Windows での exec の扱い。
- コミットと push の時機。
