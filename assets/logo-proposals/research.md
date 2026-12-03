# ロゴ設計の調査メモ（log10 ロゴ案の根拠）

調査日: 2026-12-01。Web 検索と一次ページの取得による。論文本文まで読めたものと、抄録・二次要約しか確認できなかったものを区別して書く。

## 1. 調べたこと

### 実証研究

| 出典 | 内容 | 確認の深さ |
|---|---|---|
| Henderson & Cote (1998) "Guidelines for Selecting or Modifying Logos", Journal of Marketing 62(2) | 195 個のロゴを 13 の造形特性で評価。「正しく再認される」ロゴは、自然さ(見慣れた対象を表す)が高く、調和(対称・均衡)が高く、精緻さは中程度。極端に単純でも極端に複雑でもない。 | 抄録と二次要約のみ。本文 PDF は取得できず、数値は未確認 |
| Luffarelli, Mukesh & Mahmood (2019) "Let the Logo Do the Talking", Journal of Marketing Research 56(5) | 何の会社・製品かを示す「記述的」なロゴは処理しやすく、本物らしさの印象とブランド評価・購買意向を上げる。6 つの研究、423 ブランドの売上分析を含む。既に有名なブランドでは効果が小さいという要約あり。 | 抄録と二次要約。有名ブランドでの減衰は二次情報のみ |
| Blake, Nazarian & Castel (2015) "The Apple of the mind's eye", QJEP | 85 人の学生に Apple のロゴを記憶で描かせた結果、正確に描けたのは 1 人。似た候補から本物を選べたのも半数未満。事前の自信と成績が大きく乖離。人は細部ではなく要旨(gist)だけを覚える。 | UCLA の発表ページで数値を確認 |
| Luffarelli, Stamatogiannakis & Yang (2019) "The Visual Asymmetry Effect", JMR / Bajaj & Bond (2018), JCP | 非対称な造形は「刺激的・活動的」という印象と結びつく。刺激的な性格のブランドでは非対称が、そうでないブランドでは対称が評価を上げる。 | 二次要約のみ |
| van Grinsven & Das (2014/2016) ロゴの複雑さと露出回数 | 複雑さと再認の関係は一方向ではない(複雑なロゴが露出を重ねると再認で上回るという報告もある)。「単純なほど覚えられる」は実証で確定していない。 | 題名と二次引用のみ。結論は保留 |

### 設計者の説明(慣習・経験則)

| 出典 | 内容 |
|---|---|
| Paul Rand (1991) "Logos, Flags, and Escutcheons" | ロゴは売るものではなく識別するもの。意味は対象との連想で後から付く。効果の条件として、識別性・視認性・使いやすさ・記憶しやすさ・普遍性・耐久性を挙げ、できるだけ単純に指し示すことを求める。 |
| Sagi Haviv (Chermayeff & Geismar & Haviv) のインタビュー | 基準は 3 つ: 適切、記憶に残り識別できる(一、二度見ただけで説明か素描ができる)、単純。過程: 素描で数百案を探索、色は後回しで白黒のシルエットから始める、実際の用途と各サイズで試してから提示する。 |
| Google Material Design のプロダクトアイコン指針 | キーライン形状(192dp の枠に対し正方形 152dp、円 176dp、縦横の長方形 128×176dp)で大きさと配置を揃える。少数の幾何形状で構成する。 |

## 2. 導いた原則

実証に裏づけがあるもの:

- E1 要旨で覚えられる: 記憶に残るのは細部ではなく一言で言える全体形。案ごとの違いは細部ではなく全体形で作る。(Blake ほか 2015)
- E2 名前や中身を示す: 新しく無名のものほど、何であるかが読めるロゴが有利。log10 なら「対数のグラフ」か「10」が読めること。(Luffarelli ほか 2019)
- E3 見慣れた対象・調和・中程度の精緻さ: 再認には、既知の対象に見えること、均衡、要素が少なすぎも多すぎもしないこと。(Henderson & Cote 1998、本文未確認)
- E4 非対称は動きの印象: 対称は安定、非対称は活動的。どちらを取るかは製品の性格で決める。(二次要約のみ)

設計者の慣習であるもの:

- C1 単純で識別できる: 一、二度見て素描できる形。(Rand, Haviv)
- C2 白黒のシルエットで成立させる: 色に頼らない。今回の白黒・同一線幅の条件と一致する。(Haviv)
- C3 小サイズと実用途で試す: 32px と 16px で潰れないこと。(Haviv)
- C4 キーラインに合わせた大きさ: 図形を枠の約 8 割まで使う。参考版(logo.svg)の正方形は枠の約 55% で小さい。(Material Design)

注意点:

- Rand の「ロゴは説明しなくてよい」と E2 は食い違う。Rand の主張は長年の露出がある企業を前提にしており、無名の新規アプリには E2 の実証結果を優先した。
- 「単純なほど良い」は慣習であり、実証は E3 の「中程度」と複雑さ研究の混在した結果にとどまる。

## 3. 原則による最初の案の見直し

調査前の下書き 5 案のうち 3 案を差し替えた。

- 原点枠(枠を (0,0)–(10,1) にし、曲線が x=1 で底辺を離れる): 参考版との違いが細部だけで、E1 に反する。32px で隙間が潰れる。→ 「窓」に差し替え。
- 相乗平均の十字(x=√10 と y=1/2 の線が曲線上で交わる): 線が多く、C3 を満たさない。→ 「水準線」に差し替え。
- 全面裁ち落とし(黒い正方形そのものを枠とし、線は曲線 1 本): 単純だが、ただの弧に見えて識別性(C1)が弱い。→ 「ひれ」に差し替え。
- 「10」のモノグラムと角の印は原則を満たすので残し、C4 に合わせて大きくした。

## 出典 URL

- Henderson & Cote 1998(書誌): https://acnpsearch.tweb-dev.unibo.it/singlejournalindex/53137375
- Henderson & Cote 1998(本文 PDF、今回は取得失敗): https://newion.uwinnipeg.ca/~ssingh5/Lm/logo-guide.pdf
- Henderson & Cote の要約を含む後続研究: https://core.ac.uk/download/18521753.pdf
- Luffarelli ほか 2019(原稿): https://sussex.figshare.com/articles/journal_contribution/Let_the_logo_do_the_talking_the_influence_of_logo_descriptiveness_on_brand_equity/23483705
- Luffarelli ほか 2019(書誌): https://westminsterresearch.westminster.ac.uk/item/qqv8q/let-the-logo-do-the-talking-the-influence-of-logo-descriptiveness-on-brand-equity
- 同研究への設計者側の批評(AIGA Eye on Design): https://eyeondesign.aiga.org/researchers-want-to-help-you-design-more-successful-logos-but-do-they-have-good-advice/
- Blake ほか 2015(論文 PDF): https://castel.psych.ucla.edu/wp-content/uploads/sites/111/2016/11/BlakeNazarianCastel2015-AppleQJEP.pdf
- Blake ほか 2015(UCLA 発表): https://www.uclahealth.org/news/release/85-college-students-tried-to-draw-the-apple-logo-from-memory-84-failed
- Visual Asymmetry Effect(IE の解説): https://ie.edu/insights/articles/can-a-symmetrical-logo-be-bad-for-your-brand
- Bajaj & Bond 2018: https://www.scheller.gatech.edu/directory/research/marketing/bond/pdf/bajaj_bond_jcp_2018.pdf
- van Grinsven & Das(書誌): https://katalog.lib.cas.cz/KNAV/EdsRecord/edsair,edsair.dedup.wf.001..f017337e52b51b39cf0481794391f332
- Paul Rand 1991: https://www.paulrand.design/writing/articles/1991-logos-flags-and-escutcheons.html
- Sagi Haviv インタビュー: https://logogeek.uk/podcast/sagi-haviv/
- Material Design アイコン指針: https://m1.material.io/style/icons.html
