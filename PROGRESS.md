# PROGRESS

更新: 2026-11-22 04:07 JST（`kernel_log_verify`・`cell_read_10mb_limit50` の後退修正と再計測・バイナリ更新） / 担当: Antigravity + opencode-go/glm-5.3
このファイルは未完了の作業だけを持つ。検証まで完了した項目は載せない。

## 未着手（依存順）

- [ ] **実用試験の継続** Claude Code の追加10ケースのうち、記憶の再読は応答が返らず中断。各ケースの成果物と期待値の照合、MCP の連鎖、プロバイダの残課題、全体検証は未完了。試験記録は `%TEMP%/claude/d08e53ed9a797689/1d1692eb-42bb-45ff-ab84-795a4f27be11/scratchpad/`。
- [ ] **試験の隔離** 前回の記憶テストは host セルで実行され、架空の規約を実際の Claude Code の記憶へ書いた。該当する記憶と索引・既存記憶への変更は復元済み。再試験は専用の HOME を使い、実データに触れないようにする。

- [ ] **F1–F3**（`spec/v2/workplan.md` §4 F）実装と単体試験と通しの確認は済み、別文脈のレビュー待ち。F1：フリートの話題は Host が Spawn/開始/End で流す（`log10-host/src/host/agents.rs` の `fleet`・`publish_task`）。F2：子ごとの model・effort・budget・provider（`home/providers.toml`）。F3：`ask` は `questions` の列、答えは1つの発話。
- [ ] **F4・F5** 実装済み。2026-11-17 に実モデル（meta/muse-ember、meta 固定）で簡易確認：`exec --attach` の画像を正しく読んだ、`command` の外部 CLI を呼んで `save_as` で保存し新しいセッションで名前とモデルを指定して呼べた（一覧外の値は拒否）、子の報告は A2A の Task。全 crate の試験合格。未確認：TUI・GUI の画面での表示と回答、`provider` の切り替え、外の A2A エージェントとの会話の継続。別文脈のレビュー待ち。
- [ ] **既知の課題（2026-11-17 の小計測）** polyglot の grade-school で 49KB の bash 出力が履歴に残り、meta がキャッシュしないため log10 の費用が膨らむ（明示キャッシュ R4 か bash の上限 48KB の見直しを実測で決める）。

- [ ] **Q1–Q7** 往復を減らす（`spec/v2/workplan.md` §4 Q）。Q1〜Q4・Q6 は実装済み（Sonnet、2026-11-17。単体試験と模擬のみ。Opus のレビュー待ち）。Q5 とレビューは Opus が実施中。Q7（測り直し）は鍵が要るので所有者が行う。
- [ ] **R1・R3・R4・R6・R7** 実測からの修正（`spec/v2/workplan.md` §4 R）。R5・R0・R2 は完了し、`C:\Users\mosim\bench\v2-or-muse-r2\` に再実測結果と全370セッションの入出力トランスクリプト（`transcripts/`）を保存済み。残順は R1・R3・R4 → R7 → R6。
- [ ] **C2** Linuxセル実機検証（Docker/WSL2。このPCにWSL配布は未導入）。
- [ ] **C3残り** (a) Linuxのセル内中継（`relay.rs` はWindows専用）と `serve_unix` のソケットのマウント（C2）。(b) 実ネットワークでの cargo/git/pip/npm の確認（M1試験はループバックの上流だけ）。(c) 中継に使える道具は CONNECT を話すものだけ（平文 HTTP の絶対形式の要求は 405）。`NO_PROXY=localhost,127.0.0.1,::1` なので、ループバック宛ては中継されずセルで拒まれる。(d) 人が `/名前` で呼んだ道具の出口の digest は Said に載らない（ラベルだけ）。
- [ ] **C5残り** 配布: brush・uutils（coreutilsは本来の名前でも）を `log10.exe` の隣の `tools\` に置く手順（今は `m0\tools\bin` に手で作ったものだけ。ビルド脚本がない）。`tools\` がない時の実行器は cmd（Windows）。
- [ ] **C7残り** Linux/macOS では `ExecCell::stop` が証明できないので常に拒否（戻さずに警告するだけ）。札は proto に「知らせ」の型がないため、System の Said（from=host）で出している。セル内gitはreftableで初期化する（C4実測: files backendの`git init`はC:\Usersのstatで失敗）。
- [ ] **E3 残り** 未配線: 役の `cell`/`models`/`context`/`brief`/`stop_check` はデータとして読むだけ（使うのは E2/E8/§3.13-5）。`/resume` は一覧と存在確認だけで、画面の切替は前面側。
- [ ] **E4 残り** 未実装: 内容ハッシュの承認の流れ（設計 3.6）、場の `.log10/skills` と `.log10/tools`（信頼できない場の道具はハッシュ承認が要るため読まない）。
- [ ] **E5(stdio)・E10・役のデータ配線 残り** 未: HTTP の MCP（出口経由の転送）、承認の即時反映（次回起動から）、MCP サーバーの根セッションごとの共有（今は Host に1つ）、`log10 ext add`、serve/TUI での MCP 起動。
- [ ] **E6 残り** 未: peer タスクは計画に入らず spawn の中で同期に走る（after・write 不可）、cancel 未対応、本体は peers をまだ登録しない。

- [ ] **E7 残り** 未: 本体での `serve`/`restore` の配線、索引は永続化しない（Host 起動ごとに初回で読む）。
- [ ] **E8 残り** 未: 提案の承認待ちの間その回は止まる（ブリーフの proposals は待ち件数）、`resume` は全回のログを1回読む、Why3 の `model/brief.mlw` のコメントは旧パスのまま（証明ループ中なので未編集）、本体での `Lead::serve` の配線。
- [ ] **E5・E9–E11** mcp / media / web / memory・notify。`--tools`/`--mcp`フラグはE4/E5の実装時に復活（設計によりT1では削除）。
  - 未対応（ワイヤに無い）: モデルの一覧の問い合わせ（手元の models 表で代用）、人による道具の実行（Hidden の Operator 道具 `branch`/`compact` を呼ぶ命令が無い）、`Groups` は socket に流れないので「同時」は出ない、モード「自動」（proto の Mode は3つ）、`!` shell。経過時間は再描画の時だけ進む（周期の時計を持たない）。Windows Terminal 本体と Linux の端末での手の確認、日本語 IME での手の確認は未実施。
- [ ] **G 残り**: (a) 本物の日本語 IME での手の試験。(b) 実際のモデルでの画面の通し試験。(c) Host 側に無いもの: 結果の本文（blob）の取得、1ファイルを戻す、作戦の一時停止・停止と予算、通知の話題、全履歴の検索、指揮からの指示の提案、拡張の追加・削除 — 画面は押せない札で置いてある。(d) 会話は全項目を DOM に持つ（画面外は `content-visibility`）。(e) 添付はファイル選択・ドロップ・貼り付けから `Put` で送る（WASM `1.34 MB`・`log10-gui.exe` `4.61 MB` に再ビルド済み、Escape でピッカー閉鎖・部分文の `Signal<String>` 分離・`blur`/`submit` 時保存は組み込みブラウザで確認）。(f) 実行中の点の明滅は canvas では止まったまま（一覧の点は明滅する）。(g) `build-ui.ps1` は Windows 用だけ。(h) `Escape` 押下直後のフレームで閉じたピッカーが一瞬残像描画される視覚的ラグと、設定/検索モーダル操作の実時間バラつきは未解析。
- [ ] **最適化・安全監査の残り（2026-11-22）**:
  - Why3（`spec/why3/model/`、`scripts/why3-prove.sh`）: 30 件中 23 件が証明済み（cvc5、z3 は予備、`axiom`・`admit` なし）。未証明は 7 件: `nested_labels_tighten_next`・`outside_allow_needs_rule`（`lemmas_decide` の判定単調性の補題がタイムアウト）、`budget_never_exceeded`・`starts_within_budget`（sched の step 不変条件の移植が未完）、`layer_single_pass_equiv`（単一パスと複数パスの fold の同値）、`sched_complete_no_new_orphans`（`cancel_orphans` の不変条件）、`project_resultsFor_equiv`（tail の帰納）。
  - 外の口への `Grant` 値渡し（独立監査 §2b）: `log10-desktop`（`Helper::call` / `execute_local`）、`log10-ext/src/a2a.rs`（`Peers::ask`）、`log10-ext/src/mcp.rs`（stdio `McpTool` / `Approve`）、`commands` が未徹底。
  - 並列 `batch::plan` 下での `Live::relayed` / `Live::in_nested` 分離（独立監査 §2d）: `bash` 実行中に別ツールが先に終わると `relayed` を取り合い得るためタスク単位化が必要。
  - `RoleData::cell.{hidden, labelled}` の `Mandate::view` への配線、および Why3 モデルへの `*.` / `host_forms` / `Verdict::join_with` / `DisjointRoles` 反映。
- [ ] **GUI/CLI の実機確認（2026-11-17 の修正分）** 単体・通し試験は通った: 道具ごとの打ち切り（`Tool::deadline`、既定600秒、bash 1860秒、agents・前面はなし）、取り消し後5秒の猶予で道具を手放す、固定部の上限は遅延の道具を数えない（技能やMCPを入れると general が起動できなかった）、TUI は取り消しから30秒で画面を解放、GUI は止めるの2回目で解放・実行中の表示は流れている文でも立つ・再接続で送信待ちを送る。未: Computer Use での GUI の手の確認（Enter で待ち・Ctrl+Enter で割り込み・待ちの割り込み/編集/取り消し・止める）と実モデルでの通し。GUI は OS セルだけを使うので、作業場所は先に `log10 trust <フォルダ>`（cargo などは `--toolchain`）が要る。
- [ ] **X1–X4** ブラウザ・コンピュータ制御（X2 Servo試作は未着手）。
- [ ] **B1残り**: (a) 「同時に動いた組の数」はイベントに出ない（Hostが宣言された触れ先から作る。`host.rs` の `calls`）。出すにはHost側で `Admin` か Result にグループ番号を足す必要がある（host担当）。現状は1応答あたりの呼び出し数だけ（`log10-bench coding` の "calls per response" 表、`--tasks t6` が独立読み取り4つの課題）。(b) 全機能スモーク: `crates/log10/tests/tools.rs` が模擬の openai-chat 端点で実バイナリの `log10 exec --cell host` を動かし、write・read（ファイルとフォルダ）・glob・grep・edit・bash・場の技能・プラグインの技能の Result を確かめる。残り: 同じ台本に agents・mcp・schedule・recall を足す、ログの鎖とdigestとRSS。1,000体の指揮・1,000回のブリーフもE2/E8待ち。
- [ ] **B2** Harborアダプタ `bench/harbor/`（`log10_agent.py`、README）と `scripts/build-linux.sh` は作成済み。musl向けビルドは未成功: TIOCSTI/TIOCLINUX の型は修正済み（`cargo check --target x86_64-unknown-linux-musl -p log10-cell` が通る）。リンクまでは未確認。未実行: WSL配布・Docker・harbor が無い。exec の既定は OS セルになったので、アダプタと `log10-bench coding` は `--cell host` を渡す。`exec` は `-` でstdinからプロンプトを読む（B2で追加）。
- [ ] **B3** トークンの切替は、Hostに環境変数/旗がなく、自明に足せない。足す場所と対象（design 3.13）: #2 推論の再送の最小化（Wireの形式ごと、`model/encode.rs`）、#3 読み直しの「変更なし」（`log10-ext` の files に実装済み、切替なし）、#7 圧縮境界での古いreadの跡化（`session` の fold）、#8 既定のeffort（`LOG10_EFFORT` と `--effort` は既にあり、これだけで測れる）。確認と審査役の回数は、`--approver human|reviewer` と `external` で測る（Resultの `rules` とAdmin Answerを数える）。#2/#3/#7はM1後にhost担当が切替を足す。
- [ ] **M1受け入れ残り** Windows は `crates/log10/tests/m1.rs`（`LOG10_CELL_IT=1`）で確認済み: 実バイナリの exec が信頼したフォルダの AppContainer で書き込みとコマンドを実行し、直接の通信と外への書き込みが拒まれ、許可した宛先だけ出口を通り、ログの鎖が検証でき、Result に規則の digest と `external` が残る。信頼していないフォルダは拒否。残り: Linux（C2）、§6 の「小さい課題 5 × 3 の測り直し」（実モデル、B段）、信頼の時の「自分のものか外から来たものか」の問い（`log10 trust` は聞かない）、`doctor` からの取り消し（今は `log10 trust --revoke` と、install の取り消しの口がない）。

## 阻害要因

- このPCにWSL配布がなく、C2の実機検証はDockerかWSL導入が要る。
- C ドライブの空きが少なく、前回の実モデル試験でディスク容量不足が発生した。今回の試験では再生成可能なビルドキャッシュを一部整理した。
- 前回の実モデル試験スクリプト `scratchpad/run3.sh` に OpenCode Go の API キーが平文で残っている。キーを失効・交換する必要がある。

## 実APIの累計費用（このセッション）

- Claude Code の OpenCode Go 試験と今回の再試験: 金額不明（利用量・課金明細を未確認）。

- R5/R0/R2後 再実測（`C:\Users\mosim\bench\v2-or-muse-r2\`、`meta/muse-ember`）: 合計 **$1.3031**（`coding` $0.0090 + `polyglot` $0.0675 + `tool-search` $1.2266）。
- R1/R4/S1-S9後 `polyglot` 同時比較（`C:\Users\mosim\bench\v2-or-muse-r4-polyglot\`、`meta/muse-ember`・`provider=meta`・`effort=medium`）: **$0.0725**（`log10` $0.0395 + `pi` $0.0330）。
- 価格（OpenRouter実測）: 入力 $0.10/M、出力 $0.50/M、キャッシュ読取 $0.004/M、書込 $0.125/M。
