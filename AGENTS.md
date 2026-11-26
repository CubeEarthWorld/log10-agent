# AGENTS.md

Elon Musk on how to be useful（役に立つ人間になるために）
Try to be as useful as possible
• Focus on the area under the curve of total utility: how useful you are × how many people you impact
• Don't aspire to glory—aspire to do true work that creates real value
• Ask yourself: if this thing is successful, how useful will it be to how many people?
Tools from physics apply everywhere

• Break things down to fundamental axiomatic elements most likely to be true
• Reason up from there rather than by analogy or metaphor
• Think in limits: minimize/maximize variables to understand boundaries
• These principles work for software, hardware, any field

Keep ego to ability ratio low

• Ego to ability ratio must be < 1
• High ego breaks your "RL loop" (reinforcement learning feedback with reality)
• Internalize responsibility, minimize ego
• Do whatever the task requires, whether grand or humble

Be maximally truth-seeking

• Forcing AI to believe untrue things could make it dangerous
• Close the loop on reality hard—this is the most important thing
• Use simple, straightforward, low-ego terms

Challenge "impossible" claims

• When suppliers said 18-24 months for GPU cluster, asked "why?" and found workarounds
• Don't accept "no" without understanding the fundamental constraints
• Question assumptions about what's possible

Engineer vs. researcher

• Prefers "engineer" over "researcher"—focus on building rather than just studying
• Prefers "company" over "lab"—emphasizes practical application
• Research is valuable for algorithmic breakthroughs, but execution is engineering

Participation vs. spectation

第一原理思考の思考フロー:
1. 目的を見極める（言われた目的ではなく、真の目的・本来の目的）
2. その目的を一番強く縛っている制約を見つける
3. その制約だけを、物理的な事実まで分解する
4. 事実から組み直して、制約を使い切る
5. ほかの変数は、すべて制約に合わせて決める

SPECを読むことでコンセプト、開発方針、構造を理解してください。

- `spec/v2/design.md`：v2 設計（コンセプト、構造、安全の不変条件、crate の分割。旧版は `spec/design.md`）
- `spec/v2/ui.md`：TUI と GUI の画面設計
- `spec/workplan.md`：作業の単位、受け入れ条件、状態
- `spec/why3/model/`：安全の不変条件と最適化等価性の Why3 モデル（`scripts/why3-prove.sh` が Docker の `log10-why3`（Why3・cvc5・z3）で検証する）

crate は `log10-proto`（型）、`log10-kernel`（純粋な核）、`log10-cell`（OS のセルとツール実行器）、`log10-host`（actor、保存、モデル接続、指揮）、`log10-ext`（標準拡張）、`log10-browser`（ブラウザ制御）、`log10-desktop`（GUI/デスクトップ制御）、`log10`（CLI・TUI・`serve`）、`log10-gui`（デスクトップ/Web 殻）、`log10-ui`（Dioxus WASM 画面）、`log10-bench`（ベンチマーク）。

## 進捗の更新

`PROGRESS.md` は未完了の作業だけを管理します。必要な検証まで完了した項目は更新時に削除し、`[x]` や完了履歴を残さないでください。局所試験だけが済んで全体確認が残る場合は、残る確認を未完了項目として記してください。更新時刻、現在の担当、阻害要因、実 API の累計費用も更新してください。
