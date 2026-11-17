//! Result rows (JSONL) and the summary table of the tool-search benchmark.

use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt::Write;

#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub kind: &'static str,
    pub format: String,
    pub size: usize,
    pub arm: String,
    pub model: String,
    pub task: String,
    pub task_kind: String,
    pub tags: Vec<String>,
    pub solved: bool,
    pub fail: Option<String>,
    pub wrong_calls: usize,
    pub wrong_side_effects: usize,
    pub rejected_calls: usize,
    pub repeated_calls: usize,
    /// `repeated_after_success` when a solved run kept going (efficiency, not correctness).
    pub note: Option<String>,
    pub index_budget: usize,
    pub searches: usize,
    pub search_detail: Vec<String>,
    pub rejected_detail: Vec<String>,
    pub rounds: usize,
    pub input_uncached: u64,
    pub input_cached: u64,
    pub cache_write: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cost: f64,
    pub first_request_bytes: usize,
    pub bytes_per_request: usize,
    pub tools_stable: bool,
    pub index_tier: String,
    pub tool_count: usize,
    pub error: Option<String>,
}

/// USD per million tokens: uncached input, cached input, output.
#[derive(Debug, Clone, Copy)]
pub struct Price(pub f64, pub f64, pub f64);

impl Price {
    pub fn parse(s: &str) -> Result<Price, String> {
        let v: Vec<f64> = s.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        match v.as_slice() {
            [a, b, c] => Ok(Price(*a, *b, *c)),
            _ => Err(
                "--price needs three numbers: input,cached,output (USD per million tokens)".into(),
            ),
        }
    }
    pub fn cost(&self, uncached: u64, cached: u64, written: u64, output: u64) -> f64 {
        let m = 1e-6;
        ((uncached + written) as f64 * self.0 + cached as f64 * self.1 + output as f64 * self.2) * m
    }
}

fn avg(sum: f64, n: usize) -> f64 {
    sum / n.max(1) as f64
}

/// One line per format x size x arm, averages per task, then the failure breakdown.
pub fn summary(rows: &[Row]) -> String {
    let mut order: Vec<(String, usize, String)> = Vec::new();
    let mut cells: BTreeMap<(String, usize, String), Vec<&Row>> = BTreeMap::new();
    for r in rows.iter().filter(|r| r.kind == "result") {
        let k = (r.format.clone(), r.size, r.arm.clone());
        if !order.contains(&k) {
            order.push(k.clone());
        }
        cells.entry(k).or_default().push(r);
    }
    let mut s = String::new();
    writeln!(
        s,
        "{:<10} {:>5} {:<9} {:<6} {:>3} {:>6} {:>5} {:>6} {:>8} {:>8} {:>6} {:>8} {:>8} {:>7} {:>6}",
        "format",
        "size",
        "arm",
        "tier",
        "n",
        "solved",
        "wrong",
        "rounds",
        "in_unc",
        "in_cache",
        "out",
        "cost_usd",
        "first_KB",
        "KB/req",
        "stable"
    ).ok();
    for k in &order {
        let Some(rs) = cells.get(k) else { continue };
        let n = rs.len();
        let sum = |f: &dyn Fn(&Row) -> f64| rs.iter().map(|r| f(r)).sum::<f64>();
        let solved = rs.iter().filter(|r| r.solved).count();
        let stable = rs.iter().all(|r| r.tools_stable);
        let tier = rs
            .first()
            .map(|r| r.index_tier.as_str())
            .unwrap_or_default();
        writeln!(
            s,
            "{:<10} {:>5} {:<9} {:<6} {:>3} {:>5.0}% {:>5.2} {:>6.2} {:>8.0} {:>8.0} {:>6.0} {:>8.4} {:>8.1} {:>7.1} {:>6}",
            k.0,
            k.1,
            k.2,
            tier,
            n,
            100.0 * solved as f64 / n as f64,
            avg(sum(&|r| r.wrong_calls as f64), n),
            avg(sum(&|r| (r.rounds) as f64), n),
            avg(sum(&|r| r.input_uncached as f64), n),
            avg(sum(&|r| r.input_cached as f64), n),
            avg(sum(&|r| r.output as f64), n),
            sum(&|r| r.cost),
            avg(sum(&|r| r.first_request_bytes as f64), n) / 1000.0,
            avg(sum(&|r| r.bytes_per_request as f64), n) / 1000.0,
            if stable { "yes" } else { "NO" },
        ).ok();
    }
    writeln!(
        s,
        "\nper-task averages: wrong = executed calls that were not the expected next step; cost uses --price (assumed)."
    ).ok();
    for k in &order {
        let Some(rs) = cells.get(k) else { continue };
        let mut f: BTreeMap<&str, usize> = BTreeMap::new();
        for r in rs {
            if let Some(x) = &r.fail {
                *f.entry(x.as_str()).or_default() += 1;
            }
        }
        if !f.is_empty() {
            let list: Vec<String> = f.iter().map(|(a, b)| format!("{a}={b}")).collect();
            writeln!(s, "failures {} {} {}: {}", k.0, k.1, k.2, list.join(" ")).ok();
        }
    }
    let mut loops: BTreeMap<String, usize> = BTreeMap::new();
    for r in rows.iter().filter(|r| r.note.is_some()) {
        *loops
            .entry(format!("{} {} {}", r.format, r.size, r.arm))
            .or_default() += 1;
    }
    for (k, n) in &loops {
        writeln!(s, "repeated_after_success (solved, wasted work) {k}: {n}").ok();
    }
    writeln!(
        s,
        "\nindex tier the Host sent (<tools> in the first message):"
    )
    .ok();
    for k in &order {
        if let Some(r) = cells.get(k).and_then(|v| v.first()) {
            writeln!(
                s,
                "  {} {} {}: {} @ {} B",
                k.0, k.1, k.2, r.index_tier, r.index_budget
            )
            .ok();
        }
    }
    s
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;

    fn row(task: &str, solved: bool, fail: Option<&str>) -> Row {
        Row {
            kind: "result",
            format: "chat".into(),
            size: 300,
            arm: "deferred".into(),
            model: "m".into(),
            task: task.into(),
            task_kind: "single".into(),
            tags: vec![],
            solved,
            fail: fail.map(Into::into),
            wrong_calls: 0,
            wrong_side_effects: 0,
            rejected_calls: 0,
            repeated_calls: 0,
            note: None,
            index_budget: 2000,
            searches: 1,
            search_detail: vec![],
            rejected_detail: vec![],
            rounds: 3,
            input_uncached: 1000,
            input_cached: 3000,
            cache_write: 0,
            output: 50,
            reasoning: 0,
            cost: 0.001,
            first_request_bytes: 4000,
            bytes_per_request: 5000,
            tools_stable: true,
            index_tier: "counts".into(),
            tool_count: 300,
            error: None,
        }
    }

    #[test]
    fn summary_table_format() {
        let rows = vec![
            row("a", true, None),
            row("b", false, Some("never_searched")),
            row("c", true, None),
            row("d", false, Some("never_searched")),
        ];
        let s = summary(&rows);
        let lines: Vec<&str> = s.lines().collect();
        assert!(
            lines[0].starts_with("format")
                && lines[0].contains("solved")
                && lines[0].contains("first_KB")
        );
        assert!(
            lines[1].starts_with("chat")
                && lines[1].contains("deferred")
                && lines[1].contains("counts")
        );
        assert!(
            lines[1].contains("50%") && lines[1].contains("yes"),
            "{}",
            lines[1]
        );
        assert!(s.contains("failures chat 300 deferred: never_searched=2"));
        assert!(s.contains("chat 300 deferred: counts @ 2000 B"));
    }

    #[test]
    fn price_parse_and_cost() {
        let p = Price::parse("1.0,0.1,4.0").unwrap();
        assert!((p.cost(1_000_000, 1_000_000, 0, 1_000_000) - 5.1).abs() < 1e-9);
        assert!(Price::parse("1,2").is_err());
    }
}
