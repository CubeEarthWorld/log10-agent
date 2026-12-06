# P0c：keyring の試作（2026-12-02）

捨てる試作である。値はすべて作りもの。項目の名前は `log10-p0c-test-` で始め、全部消したことを名前ごとに確かめた。
印：**測**＝測った、**源**＝ソースか公式文書で読んだ、**推**＝推論、**未**＝試していない。

## 1. 依存（測）

| OS | store | 公開日 | 外部の package 数（normal + build） |
| --- | --- | --- | --- |
| Windows x64 | `windows-native-keyring-store` 1.1.0（`default-features = false`） | 2026-05-24 | 7 |
| macOS arm64 | `apple-native-keyring-store` 1.0.3（`keychain`） | 2026-11-22 | 9 |
| Linux x64・arm64 | `zbus-secret-service-keyring-store` 1.0.1（`rt-async-io-crypto-rust`、2026-08-15）と `linux-keyutils-keyring-store` 1.0.0（2026-04-21） | — | 102 |

- 共通は `keyring-core` 1.1.0（2026-11-20）。5つとも MIT OR Apache-2.0。ほかの依存も MIT、Apache-2.0、Unlicense OR MIT、Unicode-3.0（AND）などで、コピーレフトはない。配布物には表示が要る。
- `cc`・`cmake`・`pkg-config`・`bindgen`・openssl・libdbus・tokio は 0。`windows-sys` と macOS の `*-sys` は OS の宣言だけで、C をビルドしない。Linux は `async-io` と `async-executor` を使う（tokio ではない）。
- Linux（musl）は、Windows から `rust-lld` だけでリンクできた。macOS は `cargo tree` だけで、ビルドは**未**。
- zbus の store は `secret-service` 5.2 に依存する（最新は 6.0.0）。

```
cargo tree -e normal,build --target <triple> --prefix none --no-dedupe -f '{p}|{l}' 2>/dev/null
CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld cargo build -j 4 --target x86_64-unknown-linux-musl
```

## 2. Windows（測。文書のものは源）

- 保存、読み出し、削除ができ、別のプロセスからも読めた。ない項目の読み出しと削除は `NoEntry`。
- 上限は 2,560 バイト。`set_password` は UTF-16 なので ASCII で 1,280 文字まで、`set_secret` は 2,560 バイトまで。超えると `TooLong`。164 文字の鍵、日本語、絵文字、改行は往復した。空の値は保存できてしまう。
- `set_secret` で書いた UTF-8 を `get_password` で読むと `BadEncoding` になった。このエラーは生の値を持ち、`Debug` で出る（源）。**keyring のエラーを `{:?}` で出さない。**
- **名前の大文字と小文字。** `…Case` に 30 文字、`…case` に 40 文字を書くと、どちらの名前でも 40 文字が読めた。`…Case` を1回消すと、**どちらの名前でも 30 文字（古い値）が読めた**。もう1回消すと `NoEntry` になった。文書は、名前は大文字と小文字を区別しないと書く（源）。内部で2項目になった理由は調べていない。
- 既定の残し方は `Enterprise`。`persistence=Local` を付けて書くと `Local` に変わった。文書では、どちらも次のログオンの後も残り、`Enterprise` はローミングの設定があるとほかの PC からも見える。`Session` はログオフで消える（源）。再起動とローミングは**未**。
- スレッド A で書き、終了を待ってから B で読む：200 回で誤り 0。store の文書は、同じ項目を同時に触ると順が入れ替わりうると書く（源）。
- 保管庫が断る例は、セルの中の error 5（`PlatformFailure`）だけ測った。ログオンセッションがない時は `NoStorageAccess`（源）。方針で禁じた時は**未**。

## 3. Linux（Debian のコンテナ、uid 1000、既定の seccomp、`--network none`）

| 状況 | 結果（測） |
| --- | --- |
| バスの変数なし | `PlatformFailure`（接続先なし）、126 ms |
| ソケットがない | 同じ、93 ms |
| バスはあるが Secret Service がない | `PlatformFailure`（`ServiceUnknown`）、163 ms |
| **接続を受けて返事をしないバス** | **`Store::new()` が 20 秒たっても戻らない**（試験側の期限で打ち切り） |
| gnome-keyring、解錠済み | 往復、別プロセスの読み出し、40,000 バイト、大文字と小文字の区別ができた |
| 施錠、画面なし | `NoStorageAccess: prompt dismissed`、約 55 ms |
| **施錠、窓が開いたまま** | 8 秒で戻らない。**同じ store の別の呼び出しも 4 秒で戻らない**。別の store を開くことはできた |

- 「窓が開いたまま」は、窓を出すプログラムを `sleep` に替えて作った。KWallet、KeePassXC、本物の窓は**未**。
- 期限はどこにも設定されていない。store は呼び出しの間ずっと `Mutex` を持つ（源）。
- keyutils は、既定の seccomp で書き込みも読み出しも `NoStorageAccess: PermissionDenied`（1 ms 未満）。**`Store::new()` は成功するので、開けただけでは使えると言えない。** Docker の文書は、`add_key`・`keyctl`・`request_key` を止めると書く（源）。seccomp は緩めていない。keyutils の正常な動作は**未**。
- keyutils は session の鍵輪に書き、取れれば UID ごとの persistent の鍵輪にもつなぐ。取れなければ黙って session だけになる（源）。session がなければ、同じ UID で共有する user-session が使われうる。persistent の期限は `persistent_keyring_expiry` で、取るたびに戻る（源）。実際の期限は**未**（コンテナにこのファイルがない）。
- persistent は UID ごとなので、同じ利用者の別プロセスは、自分の鍵輪につないで読めると考える（**推**。権限の表は確かめていない）。

## 4. `os` のセルから

- **Windows（測）。** `log10-cell` の写しに試験を1つだけ足した（`enter` は同じ。ACL の変更は自分の一時フォルダだけ）。Host が作った項目の読み出し（上書きを試す前と後）、上書き、削除と、セルからの新しい項目の作成、読み出し、削除は、**7 回とも error 5（アクセス拒否）**で、1.1〜2.4 秒かかった。Host の項目は変わらず、新しい項目もできなかった。**API でダミーを読める穴は見つからなかった。**
- `cmdkey /list:<名前>` は終了コード 0 で、何も出なかった。動いたのか分からないので、証拠にしない。プロキシ（`proxy`）付き、道具箱の capability 付き、ほかの COM や RPC の経路、保管庫のファイルを直接読む経路は**未**。
- **Linux のセルは動かせなかった（未）。** 既定の seccomp が `unshare --user` を断った。ソースでは、`keyctl`・`add_key`・`request_key` は許可の一覧にない。`/run` は載せず、`/tmp` は別の tmpfs、ネットワークの名前空間も別で、`DBUS_*` と `XDG_RUNTIME_DIR` の名前はコードにない（`env_allow` に何を渡すかは呼ぶ側が決める）。だから普通の D-Bus のソケットと鍵輪には届かないと考える（**推**）。作業場所か `read_only` の中にソケットがあれば、この推論は成り立たない。P4 で、user namespace が使える Linux で試す。

## 5. 別スレッドと取り消し

- `CredentialStore`・`Entry`・`Error` が `Send + Sync` であることを、Windows と Linux でコンパイルして確かめた（測）。共通の型なので macOS も同じはずだが、macOS の窓とスレッドは**未**。Windows、Secret Service は別スレッドで動いた。keyutils は別スレッドで断られる所まで。session の鍵輪はスレッドの認証情報に付くので、既存の鍵輪がない時の、スレッドをまたぐ動きも確かめる。
- 待つ側がやめても、止まった呼び出しは残る（測）。取り消す口はない（源）。**待つのをやめた `set` が、解錠の後で書くことがありうる**（推。遅れた書き込みは**未**）。

**案：** 専用のスレッドを1つ置き、`Store::new()` も含めて順に呼ぶ（tokio の `spawn_blocking` は、終了の時に止まった呼び出しを待つことがある）。取り消しは待つ側だけを外す。期限を過ぎた変更は「結果が分からない」と返し、それが終わるまで新しい要求はすぐ断る。順が崩れるので、別の store を開いて追い越さない。

## 6. E5 の移行

**保管庫の見分け方。** `Store::new()` の成功でも、書いて読む試しでも、再起動の後に残ることは分からない。`persistence()` は、keyutils が `UntilReboot`、ほかの3つが決め打ちの `UntilDelete` である（源）。自分のコードで選んだ store の種類を enum で持ち、Windows は `Local` で書いて属性も確かめる。Secret Service は、既定の collection がメモリだけのことも、既存の同名の項目が別の collection にあってそこへ書くこともありうる。今の store の口で、書いた collection を確かめる方法は見つけていない。**Linux でファイルを消してよいかは、所有者の判断が要る。**

**順（1ファイルずつ。失敗しても次へ進む）：**

1. 移行用の OS のロックを取る。取れなければ何もしない。鍵を書くほかの処理も同じロックを使う。
2. 通常のファイルだけを、リンクをたどらずに読む。バイト列を覚え、今の読み方と同じに前後の空白を除く。空、UTF-8 でない、2,560 バイトを超えるものは、残して知らせる。
3. **そのファイルを使う全部の接続から `SecretName` を作る。** 無効の接続、`config.json` の `key`、接続名と同じ名前のファイルも数える。`opencode` と `opencode-go` は1つのファイルを共有することがある。使う接続がないか、オリジンが決まらなければ、残して知らせる。P9 で古い接続の表を消す前に行う。
4. 名前ごとに読む。ない時だけ書く。**違う値があれば上書きせず**、ファイルを残して知らせる（新しい鍵か、別の home の鍵かもしれない）。
5. 全部の名前を読み返し、値と残し方を確かめる。
6. ファイルを読み直し、2 のバイト列と同じ時だけ消す。消せなければ残して知らせ、次の起動でやり直す。

| 失敗 | 結果 |
| --- | --- |
| 途中で落ちる、一部だけ書けた | ファイルは残る。次は、同じ値なら書かずに続ける |
| 2つのプロセス | ロックで1つだけ。ロックを知らない古い版は防げないので、古い版を閉じてから移す |
| ファイルが変わった | 6 で残る。読み直しと削除の間に古い版が書く隙は残る |
| 書き込みの結果が分からない、期限切れ | 消さない。その呼び出しが終わるまで次の鍵にも進まない |
| `.<名前>-<pid>.tmp`（GUI が途中で落ちた時に残る平文） | 鍵として使わない。移行を確かめた値と同じ時だけ消し、違えば残して知らせる |

削除は、SSD やバックアップに残った平文までは消さない。

## 7. 再現

試作のソースは一時フォルダ `scratchpad/p0-secrets` にある（再起動などで消えうる）。ビルドの出力と、試験用の Docker イメージは消した。

```
p0-secrets win suite
p0-secrets win set|get|del log10-p0c-test-<名前> [文字数]
docker run --rm --cpus 2 --memory 1g --network none -v <linux>:/p0:ro log10-p0c-test sh /p0/run.sh
docker run --rm --cpus 2 --memory 1g --network none -v <linux>:/p0:ro log10-p0c-test timeout 60 sh /p0/prompt.sh
P0C_EXE=… P0C_DIR=… cargo test -p log10-cell --lib p0c_probe -- --ignored --nocapture   # 写しの中で
```
