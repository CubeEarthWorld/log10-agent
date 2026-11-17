//! The five coding fixtures of the W8 comparison (t1..t5): files, the prompt and the check
//! command. Needs `python` (with pytest) and `node` on PATH when run.

pub struct Fixture {
    pub id: &'static str,
    pub prompt: &'static str,
    /// Shell command run in the work directory after the harness; exit 0 = solved.
    pub check: &'static str,
    pub files: &'static [(&'static str, &'static str)],
}

pub const ALL: &[Fixture] = &[
    Fixture {
        id: "t1",
        check: "python -m pytest -q",
        prompt: "The tests in this directory fail because of an off-by-one bug. Fix the bug in the source (not the tests) so that `python -m pytest -q` passes.",
        files: &[
            (
                "rangesum.py",
                "def sum_to(n):\n    \"\"\"Return 1 + 2 + ... + n (inclusive). sum_to(0) == 0.\"\"\"\n    return sum(range(1, n))\n",
            ),
            (
                "test_rangesum.py",
                "from rangesum import sum_to\n\ndef test_small():\n    assert sum_to(1) == 1\n    assert sum_to(4) == 10\n\ndef test_zero():\n    assert sum_to(0) == 0\n\ndef test_hundred():\n    assert sum_to(100) == 5050\n",
            ),
        ],
    },
    Fixture {
        id: "t2",
        check: "python -m pytest -q",
        prompt: "textutil.py has a function word_freq that is not implemented. Implement it as its docstring describes so that `python -m pytest -q` passes.",
        files: &[
            (
                "textutil.py",
                "def word_freq(text):\n    \"\"\"Return a dict mapping each lowercase word in `text` to its count.\n\n    Words are maximal runs of ASCII letters or apostrophes; everything else\n    separates words. Matching is case-insensitive. Empty text gives {}.\n    Example: word_freq(\"It's it, IT!\") == {\"it's\": 1, \"it\": 2}\n    \"\"\"\n    raise NotImplementedError\n",
            ),
            (
                "test_textutil.py",
                "from textutil import word_freq\n\ndef test_example():\n    assert word_freq(\"It's it, IT!\") == {\"it's\": 1, \"it\": 2}\n\ndef test_empty():\n    assert word_freq(\"\") == {}\n    assert word_freq(\"123 ... 456\") == {}\n\ndef test_mixed():\n    assert word_freq(\"a b a\\nB-c\") == {\"a\": 2, \"b\": 2, \"c\": 1}\n",
            ),
        ],
    },
    Fixture {
        id: "t3",
        check: "node test.js",
        prompt: "`node test.js` fails. Fix the bug in the library code (not in test.js) so that it prints ok and exits 0.",
        files: &[
            (
                "stats.js",
                "function median(xs) {\n  const s = xs.slice().sort();\n  const m = Math.floor(s.length / 2);\n  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;\n}\nmodule.exports = { median };\n",
            ),
            (
                "test.js",
                "const assert = require(\"assert\");\nconst { median } = require(\"./stats\");\nassert.strictEqual(median([3, 1, 2]), 2);\nassert.strictEqual(median([10, 9, 100, 1]), 9.5);\nassert.strictEqual(median([5]), 5);\nconsole.log(\"ok\");\n",
            ),
        ],
    },
    Fixture {
        id: "t4",
        check: "python check.py",
        prompt: "Rename the function calc_total to compute_total everywhere it is defined or used in this directory, so that `python check.py` passes. Do not edit check.py.",
        files: &[
            (
                "pricing.py",
                "def calc_total(items, tax=0.1):\n    subtotal = sum(p * q for p, q in items)\n    return round(subtotal * (1 + tax), 2)\n",
            ),
            (
                "invoice.py",
                "from pricing import calc_total\n\ndef invoice_line(items):\n    return f\"TOTAL {calc_total(items):.2f}\"\n",
            ),
            (
                "report.py",
                "import pricing\n\ndef grand(orders):\n    return sum(pricing.calc_total(o) for o in orders)\n",
            ),
            (
                "check.py",
                "import glob, sys\nfor f in glob.glob(\"*.py\"):\n    if f == \"check.py\":\n        continue\n    if \"calc_total\" in open(f, encoding=\"utf-8\").read():\n        sys.exit(f\"{f} still mentions calc_total\")\nimport pricing, invoice, report\nassert hasattr(pricing, \"compute_total\") and not hasattr(pricing, \"calc_total\")\nassert pricing.compute_total([(10, 2), (5, 1)]) == 27.5\nassert invoice.invoice_line([(10, 2)]) == \"TOTAL 22.00\"\nassert report.grand([[(1, 1)], [(2, 2)]]) == 5.5\nprint(\"ok\")\n",
            ),
        ],
    },
    Fixture {
        id: "t5",
        check: "python check.py",
        prompt: "Question: which function decides which shard a key is stored in, what modulus does the underlying hash function use, and how many shards are there? Write a short answer to answer.txt in this directory. Do not change any other file.",
        files: &[
            (
                "util/hashing.py",
                "def mix(a, b):\n    return (a * 31 + b) % 65521\n\ndef adler_like(data):\n    s = 1\n    for byte in data:\n        s = mix(s, byte)\n    return s\n",
            ),
            (
                "util/net.py",
                "RETRIES = 3\nTIMEOUT = 12\n\ndef fetch(url):\n    for _ in range(RETRIES):\n        pass\n",
            ),
            (
                "app/store.py",
                "from util.hashing import adler_like\n\nSHARDS = 16\n\ndef shard_of(key):\n    \"\"\"Pick the shard for a key.\"\"\"\n    return adler_like(key.encode()) % SHARDS\n\ndef save(key, value, db):\n    db.setdefault(shard_of(key), {})[key] = value\n",
            ),
            (
                "app/cli.py",
                "from app.store import save\n\ndef main():\n    save(\"a\", 1, {})\n",
            ),
            (
                "check.py",
                "import re, sys\na = open(\"answer.txt\", encoding=\"utf-8\").read().lower()\nok = \"shard_of\" in a and \"65521\" in a and re.search(r\"\\b16\\b\", a)\nsys.exit(0 if ok else \"answer must name shard_of, the modulus 65521 used by the hash and the shard count 16\")\n",
            ),
        ],
    },
];

/// B1's parallel-read probe: four independent reads. Not in `all` (the W8 set stays t1..t5), so
/// pick it with `--tasks t6`.
pub const PARALLEL: Fixture = Fixture {
    id: "t6",
    check: "python check.py",
    prompt: "The files cfg/a.txt, cfg/b.txt, cfg/c.txt and cfg/d.txt each hold one integer. Write the sum of the four integers to answer.txt in this directory. Do not change any other file.",
    files: &[
        ("cfg/a.txt", "17\n"),
        ("cfg/b.txt", "25\n"),
        ("cfg/c.txt", "40\n"),
        ("cfg/d.txt", "9\n"),
        (
            "check.py",
            "import sys\nsys.exit(0 if open(\"answer.txt\", encoding=\"utf-8\").read().split() == [\"91\"] else \"answer.txt must hold 91\")\n",
        ),
    ],
};

pub fn select(spec: &str) -> Result<Vec<&'static Fixture>, String> {
    if spec == "all" {
        return Ok(ALL.iter().collect());
    }
    spec.split(',')
        .map(|i| {
            ALL.iter()
                .chain(std::iter::once(&PARALLEL))
                .find(|f| f.id == i.trim())
                .ok_or_else(|| format!("unknown task `{i}` (t1..t6)"))
        })
        .collect()
}

/// Writes the fixture's files fresh into `dir` (removing what was there).
pub fn materialize(f: &Fixture, dir: &std::path::Path) -> Result<(), String> {
    std::fs::remove_dir_all(dir).ok();
    for (rel, body) in f.files {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&p, body).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn five_fixtures_materialize() {
        assert_eq!(ALL.len(), 5);
        let d = std::env::temp_dir().join(format!("log10-bench-fx-{}", std::process::id()));
        for f in ALL {
            materialize(f, &d).unwrap();
            for (rel, body) in f.files {
                assert_eq!(&std::fs::read_to_string(d.join(rel)).unwrap(), body);
            }
        }
        // t2's expected-dict test keeps its `\n` as two characters inside the Python string.
        assert!(ALL[1].files[1].1.contains("\"a b a\\nB-c\""));
        std::fs::remove_dir_all(&d).ok();
        assert!(select("t9").is_err());
        assert_eq!(select("t1,t5").unwrap().len(), 2);
        assert_eq!(select("t6").unwrap()[0].files.len(), 5);
    }
}
