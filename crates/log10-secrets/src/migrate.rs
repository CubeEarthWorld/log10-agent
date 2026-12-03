//! E5 (extensions.md §11, prototypes/secrets.md §6): moves `home/keys/<id>` into the store.
//! A file is deleted only after its key was written to a store known to survive a reboot
//! (`Tier::Durable`) and read back equal under every name that uses it, and only if the file did
//! not change meanwhile. Into a `Tier::Kept` store (Linux Secret Service) the key is moved and
//! used from there, but the file stays and a notice says so: the person decides. Otherwise the
//! file stays (it is no longer read) and a notice says why; one failure does not stop the others,
//! except a store that stops answering, which stops the run (next start retries).

use crate::{MAX_VALUE, OsSecrets, Tier};
use log10_host::secrets::{HomeId, SecretName, Secrets};
use std::path::Path;

const LOCK: &str = ".migrate.lock";

enum Fail {
    /// This file stays; go on with the next.
    Keep(String),
    /// The store failed: stop the run.
    Stop(String),
}

/// Moves the old connection tables into `providers.toml`, then the key files of `home` into
/// `s`. Returns notices for the person (ids, never values).
pub async fn migrate(home: &Path, s: &OsSecrets) -> Vec<String> {
    let mut notes = Vec::new();
    let renames = match log10_host::config::convert_legacy(home) {
        Ok(r) => r,
        Err(e) => {
            notes.push(format!("古い接続の表を providers.toml へ移せません: {e}"));
            Vec::new()
        }
    };
    notes.extend(copy_renamed(home, s, &renames).await);
    notes.extend(move_files(home, s, &renames).await);
    notes
}

/// A key stored under an id that several connections shared is now read under each
/// connection's own name: copies it there when that name has none.
async fn copy_renamed(
    home: &Path,
    s: &OsSecrets,
    renames: &[(String, String, String)],
) -> Vec<String> {
    let Ok(hid) = HomeId::load(home) else {
        return Vec::new();
    };
    let mut notes = Vec::new();
    for (id, conn, url) in renames {
        let (Ok(from), Ok(to)) = (
            SecretName::provider(&hid, id, url),
            SecretName::provider(&hid, conn, url),
        ) else {
            continue;
        };
        let copied = async {
            if s.get(&to).await?.is_none()
                && let Some(v) = s.get(&from).await?
            {
                s.set(&to, &v).await?;
            }
            Ok::<_, String>(())
        };
        if let Err(e) = copied.await {
            notes.push(format!(
                "接続 {conn} の鍵を鍵 {id} から写せません（{e}）。設定し直してください。"
            ));
        }
    }
    notes
}

async fn move_files(
    home: &Path,
    s: &OsSecrets,
    renames: &[(String, String, String)],
) -> Vec<String> {
    let dir = home.join("keys");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files: Vec<String> = rd
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n != LOCK)
        .collect();
    files.sort();
    if files.is_empty() {
        std::fs::remove_dir(&dir).ok();
        return Vec::new();
    }
    let delete = match s.tier().await {
        Ok(Tier::Durable) => true,
        Ok(Tier::Kept) => false,
        Ok(_) => {
            return vec![format!(
                "home/keys に平文の鍵が {} 個あります。再起動しても残る保管庫（{}）がないので、移さず、読み込みにも使いません。鍵は環境変数（api_key_env）で渡すか、ファイルを消してください。",
                files.len(),
                s.store()
            )];
        }
        Err(e) => {
            return vec![format!(
                "home/keys の鍵を保管庫へ移せません（{e}）。次の起動でやり直します。"
            )];
        }
    };
    // Two processes starting at once: one migrates, the other leaves it.
    let Ok(lock) = std::fs::File::create(dir.join(LOCK)) else {
        return vec!["home/keys の鍵を移せません（ロックを作れません）。".into()];
    };
    if lock.try_lock().is_err() {
        return Vec::new();
    }
    let refs = match log10_host::config::key_refs(home) {
        // A shared key file also goes to each connection that read it by another id.
        Ok(mut r) => {
            if let Ok(hid) = HomeId::load(home) {
                r.extend(renames.iter().filter_map(|(id, conn, url)| {
                    Some((id.clone(), SecretName::provider(&hid, conn, url).ok()?))
                }));
            }
            r
        }
        Err(e) => {
            return vec![format!(
                "接続の表を読めないので、home/keys の鍵を移しません: {e}"
            )];
        }
    };
    let mut notes = Vec::new();
    let mut moved = Vec::new();
    let mut gone = Vec::new();
    for id in files.iter().filter(|n| !n.starts_with('.')) {
        let names: Vec<&SecretName> = refs
            .iter()
            .filter(|(r, _)| r == id || (cfg!(windows) && r.eq_ignore_ascii_case(id)))
            .map(|(_, n)| n)
            .collect();
        match one(s, &dir.join(id), &names, delete).await {
            Ok(v) => {
                moved.push(v);
                gone.push(id.clone());
            }
            Err(Fail::Keep(why)) => notes.push(format!("鍵ファイル keys/{id} を残しました: {why}")),
            Err(Fail::Stop(why)) => {
                notes.push(format!(
                    "保管庫が応答しないので鍵の移行を止めました（{why}）。次の起動でやり直します。"
                ));
                break;
            }
        }
    }
    // A shell that crashed mid-write left `.<id>-<pid>.tmp` holding a key in plain text.
    for t in files
        .iter()
        .filter(|n| n.starts_with('.') && n.ends_with(".tmp"))
    {
        let p = dir.join(t);
        let same = std::fs::read(&p)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .is_some_and(|v| moved.iter().any(|m| *m == v.trim()));
        if same && !delete {
            notes.push(format!("書きかけのファイル keys/{t} は移した鍵と同じです。平文なので、不要なら消してください。"));
        } else if same {
            if let Err(e) = std::fs::remove_file(&p) {
                notes.push(format!(
                    "書きかけのファイル keys/{t} を消せません: {}",
                    e.kind()
                ));
            }
        } else {
            notes.push(format!("書きかけのファイル keys/{t} を残しました（移した鍵と違います）。中身を確かめて消してください。"));
        }
    }
    if !delete && !gone.is_empty() {
        notes.push(format!(
            "鍵 {} を{}へ移し、そこから使います。この保管庫が再起動の後も鍵を残すかを確かめられないので、home/keys の平文のファイルは残しました。消すかどうかはあなたが決めてください。",
            gone.join(", "),
            s.store()
        ));
    }
    drop(lock);
    std::fs::remove_file(dir.join(LOCK)).ok();
    std::fs::remove_dir(&dir).ok();
    notes
}

/// Moves one file (deleting it when `delete`); returns its key on success.
async fn one(
    s: &OsSecrets,
    path: &Path,
    names: &[&SecretName],
    delete: bool,
) -> Result<String, Fail> {
    let keep = |w: &str| Fail::Keep(w.to_owned());
    let meta = std::fs::symlink_metadata(path).map_err(|e| Fail::Keep(e.kind().to_string()))?;
    if !meta.is_file() {
        return Err(keep("通常のファイルではありません"));
    }
    let bytes = std::fs::read(path).map_err(|e| Fail::Keep(e.kind().to_string()))?;
    let text = std::str::from_utf8(&bytes).map_err(|_| keep("UTF-8 ではありません"))?;
    // Trimmed, as the key was read before.
    let value = text.trim();
    if value.is_empty() || value.len() > MAX_VALUE {
        return Err(keep("空か、長すぎます"));
    }
    if names.is_empty() {
        return Err(keep(
            "使う接続がありません（接続の URL がないか、どの接続もこの鍵を指していません）",
        ));
    }
    for n in names {
        match s.get(n).await.map_err(Fail::Stop)? {
            Some(v) if v == value => {}
            Some(_) => {
                return Err(keep(
                    "保管庫に別の鍵が入っています。新しい方を残すため上書きしません",
                ));
            }
            None => {
                s.set(n, value).await.map_err(Fail::Stop)?;
                if s.get(n).await.map_err(Fail::Stop)?.as_deref() != Some(value) {
                    return Err(keep("保管庫から読み返した値が一致しません"));
                }
            }
        }
    }
    if !delete {
        return Ok(value.to_owned());
    }
    if std::fs::read(path).ok().as_deref() != Some(bytes.as_slice()) {
        return Err(keep("移す間に書き換えられました。次の起動でやり直します"));
    }
    std::fs::remove_file(path).map_err(|e| Fail::Keep(format!("消せません: {}", e.kind())))?;
    Ok(value.to_owned())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::tests::{Mem, mem_secrets};
    use std::path::PathBuf;
    use std::time::Duration;

    fn home(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("log10-secrets-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(d.join("keys")).unwrap();
        d
    }

    /// Writes connections as an old version did (`format`, and `key` as a key id).
    fn old_table(home: &Path, rows: &[(&str, &str, &str)]) {
        let text: String = rows
            .iter()
            .map(|(n, url, key)| {
                format!(
                    "[{n}]
format = \"chat\"
base_url = \"{url}\"
key = \"{key}\"
"
                )
            })
            .collect();
        std::fs::write(home.join("providers.toml"), text).unwrap();
    }

    fn key_of(home: &Path, conn: &str) -> String {
        log10_host::config::load_table(home).unwrap()[conn]
            .key
            .clone()
    }

    fn name(home: &Path, id: &str, url: &str) -> SecretName {
        let h = log10_host::secrets::HomeId::load(home).unwrap();
        SecretName::provider(&h, id, url).unwrap()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_store_that_cannot_prove_reboot_survival_gets_the_keys_but_the_files_stay() {
        let h = home("kept");
        old_table(&h, &[("own", "https://c.example/v1", "")]);
        let k = h.join("keys");
        std::fs::write(k.join("own"), "sk-own").unwrap();
        std::fs::write(k.join(".own-5.tmp"), "sk-own").unwrap();
        let s = mem_secrets(Mem::default(), Tier::Kept, Duration::from_secs(5));
        for run in 0..2 {
            let notes = migrate(&h, &s).await;
            // Used from the store; nothing deleted; the person is told, by id.
            let got = s.get(&name(&h, "own", "https://c.example")).await.unwrap();
            assert_eq!(got.as_deref(), Some("sk-own"), "run {run}");
            assert!(
                k.join("own").exists() && k.join(".own-5.tmp").exists(),
                "run {run}"
            );
            assert!(
                notes
                    .iter()
                    .any(|n| n.contains("own") && n.contains("残しました")),
                "{notes:?}"
            );
            assert!(notes.iter().all(|n| !n.contains("sk-")), "{notes:?}");
        }
        assert_eq!(key_of(&h, "own"), "secret");
        std::fs::remove_dir_all(&h).ok();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn verified_keys_move_and_everything_else_stays() {
        let h = home("move");
        old_table(
            &h,
            &[
                ("opencode", "https://a.example/v1", "opencode"),
                ("opencode-go", "https://b.example/v1", "opencode"),
                ("own", "https://c.example/v1", ""),
                ("clash", "https://d.example/v1", "clash"),
            ],
        );
        let k = h.join("keys");
        std::fs::write(k.join("opencode"), "  sk-shared\n").unwrap();
        std::fs::write(k.join("own"), "sk-own").unwrap();
        std::fs::write(k.join("clash"), "sk-old").unwrap();
        std::fs::write(k.join("orphan"), "sk-orphan").unwrap();
        std::fs::write(k.join(".opencode-77.tmp"), "sk-shared").unwrap();
        std::fs::write(k.join(".other-78.tmp"), "sk-unknown").unwrap();
        let s = mem_secrets(Mem::default(), Tier::Durable, Duration::from_secs(5));
        s.set(&name(&h, "clash", "https://d.example"), "sk-newer")
            .await
            .unwrap();

        let notes = migrate(&h, &s).await;

        let got = |id: &str, url: &str| {
            let n = name(&h, id, url);
            let s = &s;
            async move { s.get(&n).await.unwrap() }
        };
        // A shared file reaches every connection that uses it, then goes.
        assert_eq!(
            got("opencode", "https://a.example").await.as_deref(),
            Some("sk-shared")
        );
        assert_eq!(
            got("opencode-go", "https://b.example").await.as_deref(),
            Some("sk-shared")
        );
        assert_eq!(
            got("own", "https://c.example").await.as_deref(),
            Some("sk-own")
        );
        for gone in ["opencode", "opencode-go", "own", ".opencode-77.tmp"] {
            assert!(!k.join(gone).exists(), "{gone}");
        }
        // The row that used a file of its own name now names its key.
        assert_eq!(key_of(&h, "own"), "secret");
        // A different stored key is not overwritten; unused and unknown files stay, named.
        assert_eq!(
            got("clash", "https://d.example").await.as_deref(),
            Some("sk-newer")
        );
        for kept in ["clash", "orphan", ".other-78.tmp"] {
            assert!(k.join(kept).exists(), "{kept}");
            assert!(notes.iter().any(|n| n.contains(kept)), "{kept}: {notes:?}");
        }
        assert!(notes.iter().all(|n| !n.contains("sk-")), "{notes:?}");
        assert!(!k.join(LOCK).exists());
        std::fs::remove_dir_all(&h).ok();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn without_a_durable_store_nothing_moves_or_goes() {
        for tier in [Tier::UntilReboot, Tier::None] {
            let h = home("volatile");
            old_table(&h, &[("a", "https://a.example", "a")]);
            std::fs::write(h.join("keys/a"), "sk-a").unwrap();
            let mem = Mem::default();
            let notes = migrate(&h, &mem_secrets(mem.clone(), tier, Duration::from_secs(5))).await;
            assert!(h.join("keys/a").exists());
            assert!(mem.map.lock().unwrap().is_empty());
            assert_eq!(notes.len(), 1, "{notes:?}");
            std::fs::remove_dir_all(&h).ok();
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_empty_keys_folder_is_removed_and_a_held_lock_skips() {
        let h = home("empty");
        let s = mem_secrets(Mem::default(), Tier::Durable, Duration::from_secs(5));
        assert!(migrate(&h, &s).await.is_empty());
        assert!(!h.join("keys").exists());
        // Another process holds the lock: this one leaves the files alone.
        std::fs::create_dir_all(h.join("keys")).unwrap();
        old_table(&h, &[("a", "https://a.example", "a")]);
        std::fs::write(h.join("keys/a"), "sk-a").unwrap();
        let held = std::fs::File::create(h.join("keys").join(LOCK)).unwrap();
        held.lock().unwrap();
        assert!(migrate(&h, &s).await.is_empty());
        assert!(h.join("keys/a").exists());
        drop(held);
        assert!(migrate(&h, &s).await.is_empty());
        assert!(!h.join("keys").exists());
        std::fs::remove_dir_all(&h).ok();
    }
}
