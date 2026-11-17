//! `log10-bench polyglot`: the Aider polyglot benchmark (python, rust, javascript only) for the
//! harnesses of `coding`. Aider's protocol as far as headless CLIs allow: the agent gets the
//! exercise instructions and the stub files, the test files are hidden while it works and run
//! afterwards; with `--retry`, a failing exercise gets one more fresh run whose prompt adds the test
//! output (Aider continues the same chat, `log10 exec` and `pi -p` cannot, so the retry re-reads the
//! files). Pass@1 and pass@2 are reported separately.

use crate::coding::{self, Opts, Req};
use crate::util::{Args, Ran, append_line, run, write_file};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub const HELP: &str = "log10-bench polyglot --src POLYGLOT_CLONE --out DIR [--exercises python/pov,rust/macros,...] [--retry] \\\n  [coding options: --harness log10,pi --log10 --pi --runs --model --price --budget --timeout --calls]\n\n\
Default exercises: sorted names per language, every Nth from an offset (python 8/3, rust 10/4,\njavascript 16/7), written to DIR/subset.txt. Needs python+pytest, cargo and node+npm on PATH.\nThe prompt follows Aider's: instructions, then \"modify the supplied files\". Tests are hidden and run after.\nOn Windows pass the full path of pi.cmd to --pi (its node script is run directly).\n";

/// (language, every-Nth step, offset): ten exercises from the 113 python/rust/javascript ones.
const SUBSET: [(&str, usize, usize); 3] =
    [("python", 8, 3), ("rust", 10, 4), ("javascript", 16, 7)];

fn practice(src: &Path, lang: &str) -> PathBuf {
    src.join(lang).join("exercises").join("practice")
}

pub fn default_subset(src: &Path) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for (lang, step, off) in SUBSET {
        let dir = practice(src, lang);
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .flatten()
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        out.extend(
            names
                .into_iter()
                .skip(off)
                .step_by(step)
                .map(|n| format!("{lang}/{n}")),
        );
    }
    Ok(out)
}

pub struct Exercise {
    pub lang: String,
    pub name: String,
    dir: PathBuf,
    solution: Vec<String>,
    tests: Vec<String>,
}

impl Exercise {
    pub fn load(src: &Path, id: &str) -> Result<Exercise, String> {
        let (lang, name) = id.split_once('/').ok_or("exercise is lang/name")?;
        if !SUBSET.iter().any(|s| s.0 == lang) {
            return Err(format!("language `{lang}` is not available here"));
        }
        let dir = practice(src, lang).join(name);
        let cfg = std::fs::read_to_string(dir.join(".meta/config.json"))
            .map_err(|e| format!("{id}: {e}"))?;
        let cfg: Value = serde_json::from_str(&cfg).map_err(|e| e.to_string())?;
        let list = |k: &str| -> Vec<String> {
            cfg.pointer(&format!("/files/{k}"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        };
        Ok(Exercise {
            lang: lang.into(),
            name: name.into(),
            dir,
            solution: list("solution"),
            tests: list("test"),
        })
    }

    pub fn id(&self) -> String {
        format!("{}/{}", self.lang, self.name)
    }

    /// The stub files without `.meta`, `.docs` and the tests.
    pub fn materialize(&self, wd: &Path) -> Result<(), String> {
        std::fs::remove_dir_all(wd).ok();
        coding::copy_dir(&self.dir, wd)?;
        std::fs::remove_dir_all(wd.join(".meta")).ok();
        std::fs::remove_dir_all(wd.join(".docs")).ok();
        for t in &self.tests {
            std::fs::remove_file(wd.join(t)).ok();
        }
        Ok(())
    }

    /// Aider's instructions (introduction, instructions, append) and its "modify the files" tail.
    pub fn prompt(&self) -> String {
        let docs = self.dir.join(".docs");
        let mut text = String::new();
        for f in [
            "introduction.md",
            "instructions.md",
            "instructions.append.md",
        ] {
            if let Ok(t) = std::fs::read_to_string(docs.join(f)) {
                text.push_str(t.trim_end());
                text.push_str("\n\n");
            }
        }
        format!(
            "{text}####\n\nUse the above instructions to modify the supplied files: {}\nDon't change the names of existing functions or classes, as they may be called by hidden tests.\nOnly use standard libraries, don't suggest installing any packages.",
            self.solution.join(" ")
        )
    }

    pub fn retry_prompt(&self, output: &str) -> String {
        let n = output.chars().count().saturating_sub(4000);
        let tail: String = output.chars().skip(n).collect();
        format!(
            "{}\n\n####\n\nYour previous attempt is in the supplied files. It failed the hidden tests:\n\n{tail}\n\nSee the testing errors above.\nThe tests are correct, don't try and change them.\nFix the code in {} to resolve the errors.",
            self.prompt(),
            self.solution.join(" ")
        )
    }

    /// Puts the tests back, runs them, removes them again. (passed, output)
    pub fn test(&self, wd: &Path, cargo_target: &Path) -> Result<(bool, String), String> {
        for t in &self.tests {
            let to = wd.join(t);
            if let Some(p) = to.parent() {
                std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
            }
            let mut body = std::fs::read_to_string(self.dir.join(t)).map_err(|e| e.to_string())?;
            if self.lang == "javascript" {
                // Exercism ships later tests skipped (xtest/xit); Aider runs them all.
                for (a, b) in [
                    ("xtest(", "test("),
                    ("xit(", "it("),
                    ("xdescribe(", "describe("),
                ] {
                    body = body.replace(a, b);
                }
            }
            std::fs::write(&to, body).map_err(|e| e.to_string())?;
        }
        let line = match self.lang.as_str() {
            "python" => "python -m pytest -q",
            "rust" => "cargo test -- --include-ignored",
            _ => "npm test",
        };
        let mut c = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", line]);
            c
        } else {
            let mut c = Command::new("sh");
            c.args(["-c", line]);
            c
        };
        c.current_dir(wd)
            .env("CARGO_TARGET_DIR", cargo_target)
            .env("CI", "1");
        let r = run(&mut c, Duration::from_secs(300), &mut |_| {});
        for t in &self.tests {
            std::fs::remove_file(wd.join(t)).ok();
        }
        let r = r?;
        Ok((
            r.code == Some(0) && !r.timed_out,
            format!("{}{}", r.stdout, r.stderr),
        ))
    }
}

/// `npm install` once for all JavaScript exercises, into `out/work/node_modules` (found by every
/// work directory below it).
fn npm_install(first: &Exercise, work: &Path) -> Result<(), String> {
    std::fs::create_dir_all(work).map_err(|e| e.to_string())?;
    for f in ["package.json", ".npmrc"] {
        std::fs::copy(first.dir.join(f), work.join(f)).ok();
    }
    let mut c = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", "npm install --no-audit --no-fund"]);
        c
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", "npm install --no-audit --no-fund"]);
        c
    };
    c.current_dir(work);
    let r = run(&mut c, Duration::from_secs(600), &mut |_| {})?;
    if r.code == Some(0) {
        Ok(())
    } else {
        Err(format!(
            "npm install failed: {}",
            r.stderr.chars().take(400).collect::<String>()
        ))
    }
}

fn attempt(o: &Opts, h: &str, ex: &Exercise, k: usize, retry: bool) -> Result<coding::Run, String> {
    let tag = format!("{}-{}-{h}-r{k}", ex.lang, ex.name);
    let wd = o.out.join("work").join(&tag);
    let aux = o.out.join("aux").join(&tag);
    std::fs::remove_dir_all(&aux).ok();
    ex.materialize(&wd)?;
    let target = o.out.join("cargo-target");
    let mut parts: Vec<(Ran, Vec<Req>)> =
        vec![coding::launch(o, h, &wd, &aux.join("a1"), &ex.prompt())?];
    let (mut solved, out) = ex.test(&wd, &target)?;
    let pass1 = solved;
    if !solved && retry {
        parts.push(coding::launch(
            o,
            h,
            &wd,
            &aux.join("a2"),
            &ex.retry_prompt(&out),
        )?);
        solved = ex.test(&wd, &target)?.0;
    }
    let id = ex.id();
    Ok(coding::finish((h, &id, k), solved, pass1, &parts, &o.price))
}

pub fn main(args: &[String]) -> Result<i32, String> {
    // polyglot's own options are peeled off; the rest is `coding`'s.
    let (mut mine, mut rest) = (Vec::new(), Vec::new());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--src" | "--exercises" => {
                mine.push(a.clone());
                mine.extend(it.next().cloned());
            }
            "--retry" => mine.push(a.clone()),
            _ => rest.push(a.clone()),
        }
    }
    let a = Args::parse(&mine, &["retry"], &["src", "exercises"])?;
    let o = coding::parse(&rest)?;
    let src: PathBuf = a
        .get("src")
        .ok_or("--src POLYGLOT_CLONE is required")?
        .into();
    let ids: Vec<String> = match a.get("exercises") {
        Some(l) => l.split(',').map(|s| s.trim().to_owned()).collect(),
        None => default_subset(&src)?,
    };
    let exs = ids
        .iter()
        .map(|i| Exercise::load(&src, i))
        .collect::<Result<Vec<_>, _>>()?;
    std::fs::create_dir_all(&o.out).map_err(|e| e.to_string())?;
    write_file(&o.out.join("subset.txt"), &ids.join("\n"), &o.key_env)?;
    write_file(
        &o.out.join("pi-agent").join("models.json"),
        &coding::pi_models_json(&o.base_url, &o.model, &o.key_env, &o.price),
        &o.key_env,
    )?;
    write_file(&o.out.join("pi-agent").join("auth.json"), "{}", &o.key_env)?;
    if let Some(js) = exs.iter().find(|e| e.lang == "javascript") {
        npm_install(js, &o.out.join("work"))?;
    }
    let results = o.out.join("results.jsonl");
    std::fs::write(&results, "").map_err(|e| e.to_string())?;
    let (mut runs, mut spent) = (Vec::new(), 0.0);
    for ex in &exs {
        for k in 1..=o.runs {
            for h in &o.harnesses {
                if spent > o.budget {
                    return Err(format!("budget exceeded (${spent:.4} > ${})", o.budget));
                }
                let r = attempt(&o, h, ex, k, a.has("retry"))?;
                spent += r.cost;
                let line = serde_json::to_string(&r).map_err(|e| e.to_string())?;
                append_line(&results, &line, &o.key_env)?;
                runs.push(r);
            }
        }
    }
    let text = format!(
        "{}{}",
        coding::shell_banner(&o.log10, o.runs),
        coding::summary(&runs, o.calls)
    );
    write_file(&o.out.join("summary.txt"), &text, &o.key_env)?;
    std::io::Write::write_all(&mut std::io::stdout().lock(), text.as_bytes())
        .map_err(|e| e.to_string())?;
    Ok(0)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;

    fn tree(root: &Path, counts: [usize; 3]) {
        for ((lang, _, _), n) in SUBSET.iter().zip(counts) {
            for i in 0..n {
                std::fs::create_dir_all(practice(root, lang).join(format!("e{i:02}"))).unwrap();
            }
        }
    }

    #[test]
    fn subset_is_every_nth_of_the_sorted_names() {
        let root = std::env::temp_dir().join(format!("log10-bench-subset-{}", std::process::id()));
        tree(&root, [34, 30, 49]);
        let got = default_subset(&root).unwrap();
        assert_eq!(got, default_subset(&root).unwrap());
        let want = [
            "python/e03",
            "python/e11",
            "python/e19",
            "python/e27",
            "rust/e04",
            "rust/e14",
            "rust/e24",
            "javascript/e07",
            "javascript/e23",
            "javascript/e39",
        ];
        assert_eq!(got, want);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn exercise_hides_tests_and_builds_the_aider_prompt() {
        let root = std::env::temp_dir().join(format!("log10-bench-poly-{}", std::process::id()));
        let d = practice(&root, "python").join("demo");
        std::fs::create_dir_all(d.join(".meta")).unwrap();
        std::fs::create_dir_all(d.join(".docs")).unwrap();
        std::fs::write(
            d.join(".meta/config.json"),
            r#"{"files":{"solution":["demo.py"],"test":["demo_test.py"]}}"#,
        )
        .unwrap();
        std::fs::write(d.join(".docs/instructions.md"), "Say hi.\n").unwrap();
        std::fs::write(
            d.join("demo.py"),
            "def hi():\n    raise NotImplementedError\n",
        )
        .unwrap();
        std::fs::write(d.join("demo_test.py"), "from demo import hi\n").unwrap();
        let ex = Exercise::load(&root, "python/demo").unwrap();
        let wd = root.join("wd");
        ex.materialize(&wd).unwrap();
        assert!(wd.join("demo.py").exists() && !wd.join("demo_test.py").exists());
        assert!(!wd.join(".meta").exists() && !wd.join(".docs").exists());
        let p = ex.prompt();
        assert!(p.starts_with("Say hi.") && p.contains("modify the supplied files: demo.py"));
        let long = format!("HEAD{}FAILED", "x".repeat(5000));
        let r = ex.retry_prompt(&long);
        assert!(r.contains("FAILED") && !r.contains("HEAD") && r.starts_with(&p));
        std::fs::remove_dir_all(&root).ok();
    }
}
