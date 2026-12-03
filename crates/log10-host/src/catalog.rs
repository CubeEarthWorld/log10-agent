//! Many tools at a small, fixed prefix (design 3.4 「大量の道具と MCP」). Pure.
//!
//! Exposure only decides what the model is shown; it is not access control. The gate judges the
//! real tool name and arguments, never the bridge.

use log10_proto::rank::{self, Doc, distance};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Defined in `log10_proto` (fronts name it in commands); re-exported for the catalog's users.
pub use log10_proto::Exposure;
/// The exposure table's row (`log10_proto::ExposureRule`).
pub type Rule = log10_proto::ExposureRule;

/// When every non-hidden definition fits in this many bytes (about 6k tokens), sending them whole
/// costs less than the search rounds (W18: deferral lost on 30 tools in both solve rate and cost).
pub const DIRECT_BUDGET: usize = 24 * 1_024;
/// Default byte budget of the index in `<env>`.
pub const INDEX_BUDGET: usize = 2_000;
pub const SEARCH: &str = "tool_search";
pub const CALL: &str = "tool_call";
const DESC_LINE: usize = 80;
const DESC_HIT: usize = 200;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    /// Unique; MCP tools are `mcp__<server>__<tool>`.
    pub name: String,
    /// Server or extension the tool belongs to.
    pub group: String,
    pub description: String,
    /// JSON Schema of the arguments.
    pub schema: Value,
    /// The developer's choice; in a `Catalog`, the effective exposure after [`Settings`].
    pub exposure: Exposure,
}

/// The Builder's and the config's say over exposure. Exposure is presentation, never
/// authorization: the gate judges the real tool and its class whatever is shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// If the full definitions of all non-hidden tools fit in this many bytes, the deferred ones
    /// no config rule set are made direct; otherwise the developer's direct core stays the only
    /// direct set. 0 = off. Replaces the count rule `defer_min` (size, not count, is the cost).
    pub direct_budget: usize,
    /// Byte budget of [`index`].
    pub index_budget: usize,
    /// User config: any exposure, except that the developer's `Hidden` is final.
    #[serde(default)]
    pub user: Vec<Rule>,
    /// Project config: only tightens (Direct → Deferred → Hidden).
    #[serde(default)]
    pub project: Vec<Rule>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            direct_budget: DIRECT_BUDGET,
            index_budget: INDEX_BUDGET,
            user: Vec::new(),
            project: Vec::new(),
        }
    }
}

fn rank(e: Exposure) -> u8 {
    match e {
        Exposure::Direct => 0,
        Exposure::Deferred => 1,
        Exposure::Hidden => 2,
    }
}

/// Precedence: the developer's `Hidden` is final; otherwise developer < user; project only
/// tightens the result. A session's `/use` loads on top of this ([`Catalog::loadable`]).
pub fn effective(dev: Exposure, user: Option<Exposure>, project: Option<Exposure>) -> Exposure {
    if dev == Exposure::Hidden {
        return Exposure::Hidden;
    }
    let e = user.unwrap_or(dev);
    match project {
        Some(p) if rank(p) > rank(e) => p,
        _ => e,
    }
}

/// `*` matches any run of characters.
pub fn matches(pattern: &str, name: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = name.strip_prefix(first) else {
        return false;
    };
    let mut parts: Vec<&str> = parts.collect();
    let Some(last) = parts.pop() else {
        return rest.is_empty();
    };
    for p in parts {
        match rest.find(p) {
            Some(i) => rest = rest.get(i + p.len()..).unwrap_or_default(),
            None => return false,
        }
    }
    rest.len() >= last.len() && rest.ends_with(last)
}

fn last_rule(rules: &[Rule], name: &str) -> Option<Exposure> {
    let hit = rules.iter().rev().find(|r| matches(&r.pattern, name));
    hit.map(|r| r.exposure)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Catalog {
    /// group -> one-line description.
    groups: BTreeMap<String, String>,
    /// Sorted by name, unique; `exposure` is the effective one.
    tools: Vec<Tool>,
    /// Pre-built `Cfg::tools` definitions and their total JSON byte size.
    declared: Vec<Value>,
    declared_bytes: usize,
    /// What a search reads of each deferred tool, built once in `new` (nothing changes a catalog
    /// after it: every method takes `&self`).
    docs: Vec<DocIx>,
    /// Pre-tokenized BM25 index over `docs` (aligned 1:1 with `docs`).
    index: rank::Index,
}

/// A deferred tool as the search sees it: its place in `tools`, where its short name starts in
/// its name, and the lowercase forms the fuzzy path compares.
#[derive(Debug, Clone, PartialEq)]
struct DocIx {
    tool: usize,
    short_at: usize,
    short_lower: String,
    name_lower: String,
}

impl Catalog {
    /// Sorts by name, keeps the first of duplicate names and applies `s` (see [`effective`]).
    pub fn new(
        groups: impl IntoIterator<Item = (String, String)>,
        mut tools: Vec<Tool>,
        s: &Settings,
    ) -> Self {
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        tools.dedup_by(|b, a| a.name == b.name);
        for t in &mut tools {
            t.description = clean(&t.description, DESC_MAX);
            t.schema = clean_schema(&t.schema);
        }
        let mut free = BTreeSet::new();
        for t in &mut tools {
            let (u, p) = (last_rule(&s.user, &t.name), last_rule(&s.project, &t.name));
            let e = effective(t.exposure, u, p);
            if u.is_none() && p.is_none() {
                free.insert(t.name.clone());
            }
            t.exposure = e;
        }
        // Only a real budget pays for the definitions' size: with none, `all <= 0` can hold only
        // when nothing is shown and the loop below is empty anyway.
        if s.direct_budget > 0 {
            let all: usize = tools
                .iter()
                .filter(|t| t.exposure != Exposure::Hidden)
                .map(|t| definition(t).to_string().len())
                .sum();
            if all <= s.direct_budget {
                let auto = tools
                    .iter_mut()
                    .filter(|t| t.exposure == Exposure::Deferred && free.contains(&t.name));
                for t in auto {
                    t.exposure = Exposure::Direct;
                }
            }
        }
        let mut declared = Vec::new();
        let mut declared_bytes = 0usize;
        for t in &tools {
            if t.exposure != Exposure::Hidden {
                let mut d = definition(t);
                if t.exposure != Exposure::Direct
                    && let Some(o) = d.as_object_mut()
                {
                    o.insert("defer_loading".into(), json!(true));
                }
                declared_bytes += d.to_string().len();
                declared.push(d);
            }
        }
        let docs: Vec<DocIx> = tools
            .iter()
            .enumerate()
            .filter(|(_, t)| t.exposure == Exposure::Deferred)
            .map(|(tool, t)| DocIx {
                tool,
                short_at: t.name.len() - short(t).len(),
                short_lower: short(t).to_lowercase(),
                name_lower: t.name.to_lowercase(),
            })
            .collect();
        let rank_docs: Vec<Doc<'_>> = docs
            .iter()
            .filter_map(|d| {
                let t = tools.get(d.tool)?;
                Some(Doc {
                    name: &t.name,
                    short: t.name.get(d.short_at..)?,
                    description: &t.description,
                })
            })
            .collect();
        let index = rank::Index::new(&rank_docs);
        Self {
            groups: groups.into_iter().collect(),
            tools,
            declared,
            declared_bytes,
            docs,
            index,
        }
    }

    /// Some tool is declared deferred: the bridge (`tool_search`, `tool_call`) is on the wire.
    pub fn bridged(&self) -> bool {
        self.deferred().next().is_some()
    }

    /// A session may load (`/use`) only what the array declares: a hidden tool (by the developer
    /// or the settings) is not in it, and loading never changes the array.
    pub fn loadable(&self, name: &str) -> bool {
        self.get(name)
            .is_some_and(|t| t.exposure != Exposure::Hidden)
    }

    /// group -> one-line description.
    pub fn groups(&self) -> &BTreeMap<String, String> {
        &self.groups
    }

    /// The registry's tool `name` now has the description and schema this catalog recorded.
    pub fn same(&self, name: &str, description: &str, schema: &str) -> bool {
        let schema = serde_json::from_str(schema).unwrap_or_else(|_| json!({"type": "object"}));
        self.get(name).is_some_and(|t| {
            t.description == clean(description, DESC_MAX) && t.schema == clean_schema(&schema)
        })
    }

    pub fn tools(&self) -> &[Tool] {
        &self.tools
    }

    pub fn get(&self, name: &str) -> Option<&Tool> {
        let i = self
            .tools
            .binary_search_by(|t| t.name.as_str().cmp(name))
            .ok()?;
        self.tools.get(i)
    }

    pub fn names(&self, e: Exposure) -> BTreeSet<String> {
        let t = self.tools.iter().filter(|t| t.exposure == e);
        t.map(|t| t.name.clone()).collect()
    }

    /// Definitions for `Cfg::tools`: direct ones whole, deferred ones marked `defer_loading` (the
    /// encoder sends those to Anthropic and replaces them by the bridge elsewhere). Fixed for the
    /// session: loading a tool never changes this list.
    pub fn declared(&self) -> &[Value] {
        &self.declared
    }

    /// Precomputed sum of serialized byte lengths of `self.declared()`.
    pub fn declared_bytes(&self) -> usize {
        self.declared_bytes
    }

    fn deferred(&self) -> impl Iterator<Item = &Tool> {
        self.tools
            .iter()
            .filter(|t| t.exposure == Exposure::Deferred)
    }
}

fn definition(t: &Tool) -> Value {
    json!({"name": t.name, "description": t.description, "input_schema": t.schema})
}

/// Bytes of a tool description kept (MCP servers are untrusted); the rest is cut with a note.
pub const DESC_MAX: usize = 1_024;
/// Bytes of a tool schema kept; a larger one is replaced by a plain object schema with a note.
pub const SCHEMA_MAX: usize = 16 * 1_024;

/// Control characters (newlines, ESC) become spaces; then at most `max` bytes.
fn clean(s: &str, max: usize) -> String {
    let s: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if s.len() <= max {
        return s;
    }
    const NOTE: &str = " [truncated]";
    let cut = line(&s, max.saturating_sub(NOTE.len()));
    format!("{cut}{NOTE}")
}

fn clean_value(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(clean(s, usize::MAX)),
        Value::Array(a) => Value::Array(a.iter().map(clean_value).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| (clean(k, usize::MAX), clean_value(x)))
                .collect(),
        ),
        x => x.clone(),
    }
}

fn clean_schema(v: &Value) -> Value {
    let v = clean_value(v);
    let n = v.to_string().len();
    if n <= SCHEMA_MAX {
        return v;
    }
    json!({"type": "object", "description": format!("schema omitted: {n} bytes")})
}

/// First line of `s`, at most `max` bytes, cut on a char boundary.
fn line(s: &str, max: usize) -> &str {
    let l = s.lines().next().unwrap_or_default().trim();
    let end = l
        .char_indices()
        .map(|(i, c)| i + c.len_utf8())
        .take_while(|e| *e <= max)
        .last()
        .unwrap_or(0);
    l.get(..end).unwrap_or_default()
}

/// `mcp__srv__tool` in group `srv` is listed as `tool`; the search and `tool_call` accept both.
fn short(t: &Tool) -> &str {
    t.name
        .strip_prefix("mcp__")
        .and_then(|r| r.strip_prefix(t.group.as_str()))
        .and_then(|r| r.strip_prefix("__"))
        .unwrap_or(&t.name)
}

/// One line: an exact listed name is callable at once; the search reaches the rest.
pub const INDEX_HEAD: &str = "Deferred tools (tool_call takes a listed name directly; tool_search finds more by words or {\"group\":g}):\n";
/// The same on Anthropic, which has no `tool_call`: the search loads a tool before its use.
pub const INDEX_HEAD_SEARCH: &str =
    "Deferred tools (tool_search loads them by name, by words or {\"group\":g}):\n";

/// Lines that fit `budget` after `out`, then `+N more groups` if room is left for it.
fn greedy(mut out: String, lines: &[String], budget: usize) -> String {
    for (i, l) in lines.iter().enumerate() {
        let rest = lines.len() - i - 1;
        let more = if rest > 0 {
            format!("+{rest} more groups\n").len()
        } else {
            0
        };
        if out.len() + l.len() + more > budget {
            let tail = format!("+{} more groups\n", lines.len() - i);
            if out.len() + tail.len() <= budget {
                out.push_str(&tail);
            }
            break;
        }
        out.push_str(l);
    }
    out
}

/// The listing of deferred tools for `<env>`, at most `budget` bytes, same catalog → same bytes.
/// Tiers, first that fits: groups with tool descriptions → group, count and group description →
/// group and count (cut to the groups that fit). Empty when nothing is deferred or nothing fits.
/// `bridge`: the wire has `tool_call` (every format but Anthropic), which the head names.
pub fn index(c: &Catalog, budget: usize, bridge: bool) -> String {
    let head_line = if bridge {
        INDEX_HEAD
    } else {
        INDEX_HEAD_SEARCH
    };
    let mut by_group: BTreeMap<&str, Vec<&Tool>> = BTreeMap::new();
    for t in c.deferred() {
        by_group.entry(t.group.as_str()).or_default().push(t);
    }
    if by_group.is_empty() || budget < head_line.len() {
        return String::new();
    }
    let head = |g: &str| match c.groups.get(g).map(|d| line(d, DESC_LINE)) {
        Some(d) if !d.is_empty() => format!("{g}: {d}\n"),
        _ => format!("{g}:\n"),
    };
    let mut full = String::from(head_line);
    for (g, ts) in &by_group {
        full.push_str(&head(g));
        for t in ts {
            full.push_str(&format!(
                " {} - {}\n",
                short(t),
                line(&t.description, DESC_LINE)
            ));
        }
    }
    if full.len() <= budget {
        return full;
    }
    let described: Vec<String> = by_group
        .iter()
        .map(
            |(g, ts)| match c.groups.get(*g).map(|d| line(d, DESC_LINE)) {
                Some(d) if !d.is_empty() => format!("{g} ({}): {d}\n", ts.len()),
                _ => format!("{g} ({})\n", ts.len()),
            },
        )
        .collect();
    if head_line.len() + described.iter().map(String::len).sum::<usize>() <= budget {
        return format!("{head_line}{}", described.concat());
    }
    let counts: Vec<String> = by_group
        .iter()
        .map(|(g, ts)| format!("{g} ({})\n", ts.len()))
        .collect();
    greedy(head_line.into(), &counts, budget)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Found<'a> {
    pub tools: Vec<&'a Tool>,
    /// No word matched: `tools` are the nearest names by edit distance (nothing loads).
    pub suggested: bool,
    /// No word matched but one name was clearly meant: `tools` is that one, and it loads.
    pub corrected: bool,
}

/// BM25 over the deferred tools: name words weigh 3×, description words 1×; an exact (full or
/// short) name ranks first; ties break by name. No hit → names within edit distance.
pub fn search<'a>(c: &'a Catalog, query: &str, limit: usize) -> Found<'a> {
    let r = c.index.search(query, limit);
    Found {
        tools: r
            .hits
            .iter()
            .filter_map(|i| c.docs.get(*i).and_then(|d| c.tools.get(d.tool)))
            .collect(),
        suggested: r.suggested,
        corrected: r.corrected,
    }
}

fn near_d<'a>(c: &'a Catalog, q: &str) -> Vec<(usize, &'a Tool)> {
    // shortcut: the query is capped at 64 chars so the distance stays cheap on huge inputs.
    let ql: String = q.to_lowercase().chars().take(64).collect();
    let max = (ql.chars().count() / 3).max(2);
    let mut near: Vec<(usize, &Tool)> = c
        .docs
        .iter()
        .filter_map(|x| {
            let d = distance(&ql, &x.short_lower).min(distance(&ql, &x.name_lower));
            Some((d, c.tools.get(x.tool)?))
        })
        .filter(|(d, _)| *d <= max)
        .collect();
    near.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
    near
}

/// Hits a word search returns (and loads). Off Anthropic each carries its full schema, so any
/// of them can be called correctly at once (S4).
pub const SEARCH_LIMIT: usize = 5;
/// Bytes of one page of a group listing.
pub const PAGE_BUDGET: usize = 2_000;

/// The bridge's search tool. Anthropic gets this one only; its result carries `tool_reference`s.
pub fn search_tool() -> Value {
    json!({"name": SEARCH, "description": "Find deferred tools by keywords (or an exact name) and load them; or list a group by page without loading.",
        "input_schema": {"type": "object", "properties": {"query": {"type": "string"},
        "group": {"type": "string"}, "page": {"type": "integer"}}}})
}

/// One page of a group's deferred tools (names and one-line descriptions), packed into pages of
/// at most `budget` bytes in name order. Lists only: the key is `list`, so nothing is loaded.
pub fn group_page(c: &Catalog, group: &str, page: usize, budget: usize) -> String {
    let items: Vec<Value> = c
        .deferred()
        .filter(|t| t.group == group)
        .map(|t| json!({"name": t.name, "description": line(&t.description, DESC_LINE)}))
        .collect();
    if items.is_empty() {
        let groups: BTreeSet<&str> = c.deferred().map(|t| t.group.as_str()).collect();
        return json!({"error": format!("unknown group `{group}`"), "groups": groups}).to_string();
    }
    let mut pages: Vec<Vec<Value>> = vec![Vec::new()];
    let mut size = 0;
    for it in items {
        let n = it.to_string().len() + 1;
        if size + n > budget && pages.last().is_some_and(|p| !p.is_empty()) {
            pages.push(Vec::new());
            size = 0;
        }
        size += n;
        if let Some(p) = pages.last_mut() {
            p.push(it);
        }
    }
    let list = pages.get(page).cloned().unwrap_or_default();
    json!({"group": group, "page": page, "pages": pages.len(), "list": list}).to_string()
}

/// Answers a `tool_search` call: `{group, page?}` lists, `{query}` searches and loads (the body
/// and the names it loads, so the caller need not re-parse the body for [`referenced`]).
/// `schemas`: full schemas for the top hits (0 on Anthropic).
pub fn search_call(c: &Catalog, input: &Value, schemas: usize) -> (String, Vec<String>) {
    if let Some(g) = input.get("group").and_then(Value::as_str) {
        let page = input.get("page").and_then(Value::as_u64).unwrap_or(0);
        return (
            group_page(
                c,
                g,
                usize::try_from(page).unwrap_or(usize::MAX),
                PAGE_BUDGET,
            ),
            Vec::new(),
        );
    }
    let q = input
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or_default();
    // A group's name lists the group: its first five tools by name would mislead.
    let group = c
        .deferred()
        .find(|t| t.group.eq_ignore_ascii_case(q.trim()));
    if let Some(t) = group {
        return (group_page(c, &t.group, 0, PAGE_BUDGET), Vec::new());
    }
    let found = search(c, q, SEARCH_LIMIT);
    let names = if found.suggested {
        Vec::new()
    } else {
        found.tools.iter().map(|t| t.name.clone()).collect()
    };
    (search_body(&found, schemas), names)
}

/// Tools loaded since the last Fold (`Admin::Loaded`): compaction does not carry them over.
pub fn loaded(entries: &[log10_proto::Entry]) -> BTreeSet<String> {
    use log10_proto::{Admin, Entry};
    let tail = entries
        .iter()
        .rev()
        .take_while(|e| !matches!(e, Entry::Fold { .. }));
    tail.filter_map(|e| match e.admin() {
        Some(Admin::Loaded { tools }) => Some(tools.iter().cloned()),
        _ => None,
    })
    .flatten()
    .collect()
}

/// The bridge's call tool, for formats without `defer_loading`.
pub fn call_tool() -> Value {
    json!({"name": CALL, "description": "Call a deferred tool by its exact name.",
        "input_schema": {"type": "object", "properties": {"name": {"type": "string"},
        "arguments": {"type": "object"}}, "required": ["name", "arguments"]}})
}

/// Body of a `tool_search` result: `{"tools":[{name, description, input_schema?}]}` with the full
/// schema for the first `schemas` hits, or `{"tools":[],"did_you_mean":[..]}`.
pub fn search_body(found: &Found<'_>, schemas: usize) -> String {
    let v = if found.suggested {
        let names: Vec<&str> = found.tools.iter().map(|t| t.name.as_str()).collect();
        json!({"tools": [], "did_you_mean": names})
    } else {
        let hits: Vec<Value> = found
            .tools
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let mut h = json!({"name": t.name, "description": line(&t.description, DESC_HIT)});
                if i < schemas
                    && let Some(o) = h.as_object_mut()
                {
                    o.insert("input_schema".into(), t.schema.clone());
                }
                h
            })
            .collect();
        if found.corrected {
            json!({"tools": hits, "note": "no exact match; loaded the nearest name"})
        } else {
            json!({ "tools": hits })
        }
    };
    v.to_string()
}

/// The note a `tool_search` body carries ("no exact match; loaded the nearest name").
pub fn note_of(body: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Body {
        note: Option<String>,
    }
    serde_json::from_str::<Body>(body).ok()?.note
}

/// Tool names a `tool_search` body loads (empty for suggestions or foreign text).
pub fn referenced(body: &str) -> Vec<String> {
    let v: Value = serde_json::from_str(body).unwrap_or_default();
    let hits = v.get("tools").and_then(Value::as_array);
    hits.into_iter()
        .flatten()
        .filter_map(|h| h.get("name")?.as_str().map(str::to_owned))
        .collect()
}

/// Resolves a tool name the model called, through `tool_call` or directly (the Anthropic wire
/// may return a deferred name). Naming a deferred tool exactly (full or listed short name) loads
/// it: `Ok((tool, true))`; a separate search round would be pure overhead. A hidden tool or an
/// unknown name answers like an unknown tool.
pub fn resolve<'a>(
    c: &'a Catalog,
    loaded: &BTreeSet<String>,
    name: &str,
) -> Result<(&'a Tool, bool), String> {
    // Hidden answers like unknown: "exists but hidden" would only teach the model that it exists.
    let exact = c.get(name).filter(|t| c.loadable(&t.name));
    let mut by_short = c.deferred().filter(|t| short(t) == name);
    let listed = match (by_short.next(), by_short.next()) {
        (Some(t), None) => Some(t),
        _ => None,
    };
    let Some(tool) = exact.or(listed) else {
        let names: Vec<&str> = near_d(c, name)
            .into_iter()
            .take(3)
            .map(|(_, t)| t.name.as_str())
            .collect();
        return Err(if names.is_empty() {
            format!("unknown tool `{name}`")
        } else {
            format!("unknown tool `{name}`; did you mean {}?", names.join(", "))
        });
    };
    Ok((
        tool,
        tool.exposure == Exposure::Deferred && !loaded.contains(&tool.name),
    ))
}

/// [`validate`] with the tool's schema in the error, so one retry fixes the call.
pub fn check_args(t: &Tool, args: &Value) -> Result<(), String> {
    validate(&t.schema, args).map_err(|e| {
        format!(
            "invalid arguments for `{}`: {e}; schema: {}",
            t.name, t.schema
        )
    })
}

/// Resolves a `tool_call(name, arguments)` to the real call the gate judges ([`resolve`]: an exact
/// deferred name loads implicitly). Arguments may arrive as a JSON string (some models stringify
/// them).
pub fn bridge_call(
    c: &Catalog,
    loaded: &BTreeSet<String>,
    input: &Value,
) -> Result<(String, Value, bool), String> {
    let name = input
        .get("name")
        .and_then(Value::as_str)
        .ok_or("missing string argument `name`")?;
    let args = match input.get("arguments") {
        None | Some(Value::Null) => json!({}),
        Some(Value::String(s)) => {
            serde_json::from_str(s).map_err(|e| format!("`arguments` is not JSON: {e}"))?
        }
        Some(a) => a.clone(),
    };
    let (tool, loads) = resolve(c, loaded, name)?;
    check_args(tool, &args)?;
    Ok((tool.name.clone(), args, loads))
}

fn type_ok(t: &str, v: &Value) -> bool {
    match t {
        "object" => v.is_object(),
        "array" => v.is_array(),
        "string" => v.is_string(),
        "boolean" => v.is_boolean(),
        "null" => v.is_null(),
        "number" => v.is_number(),
        "integer" => v.is_i64() || v.is_u64() || v.as_f64().is_some_and(|f| f.fract() == 0.0),
        _ => true,
    }
}

/// A small JSON Schema check: `type` (string or list), `enum`, `required`, `properties` and
/// `items`, recursively. Everything else (`$ref`, `anyOf`/`oneOf`/`allOf`, `const`, `pattern`,
/// `format`, bounds, `additionalProperties`) is accepted unchecked; the server validates again.
pub fn validate(schema: &Value, v: &Value) -> Result<(), String> {
    check(schema, v, "arguments")
}

fn check(schema: &Value, v: &Value, at: &str) -> Result<(), String> {
    let Some(s) = schema.as_object() else {
        return Ok(());
    };
    let types: Vec<&str> = match s.get("type") {
        Some(Value::String(t)) => vec![t.as_str()],
        Some(Value::Array(ts)) => ts.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if !types.is_empty() && !types.iter().any(|t| type_ok(t, v)) {
        return Err(format!("{at}: expected {}", types.join(" or ")));
    }
    if let Some(e) = s.get("enum").and_then(Value::as_array)
        && !e.contains(v)
    {
        return Err(format!("{at}: not one of {}", Value::Array(e.clone())));
    }
    if let Some(o) = v.as_object() {
        for r in s
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(k) = r.as_str()
                && !o.contains_key(k)
            {
                return Err(format!("{at}.{k}: required"));
            }
        }
        if let Some(props) = s.get("properties").and_then(Value::as_object) {
            for (k, sub) in props {
                if let Some(x) = o.get(k) {
                    check(sub, x, &format!("{at}.{k}"))?;
                }
            }
        }
    }
    if let (Some(a), Some(items)) = (v.as_array(), s.get("items")) {
        for (i, x) in a.iter().enumerate() {
            check(items, x, &format!("{at}[{i}]"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    pub fn tool(name: &str, group: &str, desc: &str, exposure: Exposure) -> Tool {
        Tool {
            name: name.into(),
            group: group.into(),
            description: desc.into(),
            schema: json!({"type": "object", "properties": {"path": {"type": "string"},
                "mode": {"enum": ["a", "b"]}, "n": {"type": "integer"},
                "tags": {"type": "array", "items": {"type": "string"}}}, "required": ["path"]}),
            exposure,
        }
    }

    fn github() -> Catalog {
        let names = [
            ("create_issue", "Create a new issue in a repository."),
            ("list_issues", "List issues of a repository with filters."),
            ("get_pull_request", "Get one pull request by number."),
            ("merge_pull_request", "Merge a pull request."),
            ("search_code", "Search code across repositories."),
            ("create_branch", "Create a branch from a ref."),
            (
                "get_file_contents",
                "Read a file or directory from a repository.",
            ),
            ("push_files", "Push several files in one commit."),
            ("add_issue_comment", "Comment on an issue."),
            ("list_commits", "List commits of a branch."),
        ];
        let tools = names
            .iter()
            .map(|(n, d)| {
                tool(
                    &format!("mcp__github__{n}"),
                    "github",
                    d,
                    Exposure::Deferred,
                )
            })
            .chain([tool(
                "mcp__fs__readFile",
                "fs",
                "Read a text file.",
                Exposure::Deferred,
            )])
            .chain([tool("secret", "fs", "never shown", Exposure::Hidden)])
            .collect();
        Catalog::new(
            [(
                "github".into(),
                "GitHub issues, PRs and code\nsecond line".into(),
            )],
            tools,
            &deferring(),
        )
    }

    /// Exposure as the developer and config chose it: the size rule off.
    fn deferring() -> Settings {
        Settings {
            direct_budget: 0,
            ..Settings::default()
        }
    }

    #[test]
    fn small_catalogs_become_direct_by_size() {
        let mut few: Vec<Tool> = (0..30)
            .map(|i| tool(&format!("t{i:02}"), "g", "d", Exposure::Deferred))
            .collect();
        few.push(tool("core", "g", "d", Exposure::Direct));
        few.push(tool("secret", "g", "d", Exposure::Hidden));
        let size: usize = few
            .iter()
            .filter(|t| t.exposure != Exposure::Hidden)
            .map(|t| definition(t).to_string().len())
            .sum();
        // Both sides of the threshold: at the size everything shown goes direct, one byte under
        // it the deferred stay deferred and the developer's core stays direct.
        let at = |b: usize| {
            let s = Settings {
                direct_budget: b,
                ..Settings::default()
            };
            Catalog::new([], few.clone(), &s)
        };
        let c = at(size);
        assert_eq!(c.names(Exposure::Direct).len(), 31);
        assert_eq!(c.names(Exposure::Hidden), BTreeSet::from(["secret".into()]));
        assert!(index(&c, 10_000, true).is_empty() && !c.bridged());
        let c = at(size - 1);
        assert_eq!(c.names(Exposure::Deferred).len(), 30);
        assert_eq!(c.names(Exposure::Direct), BTreeSet::from(["core".into()]));
        assert!(
            size < DIRECT_BUDGET,
            "the default keeps this small catalog direct"
        );
        assert_eq!(
            Catalog::new([], few.clone(), &Settings::default())
                .names(Exposure::Deferred)
                .len(),
            0
        );
        // Off: the developer's choice stands.
        assert_eq!(
            Catalog::new([], few.clone(), &deferring())
                .names(Exposure::Deferred)
                .len(),
            30
        );
        // A tool a config rule deferred is not promoted back.
        let pinned = Settings {
            user: vec![Rule {
                pattern: "t01".into(),
                exposure: Exposure::Deferred,
            }],
            ..Settings::default()
        };
        let c = Catalog::new([], few, &pinned);
        assert_eq!(
            c.names(Exposure::Deferred),
            BTreeSet::from(["t01".to_owned()])
        );
        let c = github();
        assert_eq!(c.names(Exposure::Deferred).len(), 11);
        let d = c.declared();
        assert_eq!(d.len(), 11, "hidden is not declared");
        assert!(d.iter().all(|t| t["defer_loading"] == json!(true)));
    }

    #[test]
    fn index_tiers_shrink_to_the_budget() {
        let c = github();
        let full = index(&c, 100_000, true);
        assert!(
            full.contains(" create_issue - Create a new issue") && !full.contains("second line")
        );
        assert!(
            full.contains("fs:\n readFile - Read a text file."),
            "{full}"
        );
        // No names-only tier: one byte short of the full listing gives the described groups.
        let described = index(&c, full.len() - 1, true);
        assert_eq!(
            described,
            format!("{INDEX_HEAD}fs (1)\ngithub (10): GitHub issues, PRs and code\n")
        );
        let counts = index(&c, described.len() - 1, true);
        assert_eq!(counts, format!("{INDEX_HEAD}fs (1)\ngithub (10)\n"));
        let cut = index(&c, counts.len() - 1, true);
        assert_eq!(cut, format!("{INDEX_HEAD}+2 more groups\n"));
        eprintln!(
            "index bytes: head {}, full {}, counts {}",
            INDEX_HEAD.len(),
            full.len(),
            counts.len()
        );
        // The head is one short line inside the index budget (W18 fix round).
        assert!(INDEX_HEAD.len() <= 110 && !INDEX_HEAD.trim_end().contains('\n'));
        // Anthropic has no `tool_call`: its head does not name it.
        let a = index(&c, 100_000, false);
        assert!(
            a.starts_with(INDEX_HEAD_SEARCH) && !a.contains("tool_call"),
            "{a}"
        );
    }

    #[test]
    fn search_ranks_exact_then_name_then_description() {
        let c = github();
        let f = search(&c, "create_issue", 3);
        assert_eq!(
            f.tools.first().map(|t| t.name.as_str()),
            Some("mcp__github__create_issue")
        );
        let f = search(&c, "pull request", 2);
        let n: Vec<&str> = f.tools.iter().map(|t| t.name.as_str()).collect();
        // Same name weight; the shorter description wins (BM25 length normalisation).
        assert_eq!(
            n,
            [
                "mcp__github__merge_pull_request",
                "mcp__github__get_pull_request"
            ]
        );
        // camelCase splits: `readFile` matches both words in its name.
        let f = search(&c, "read file", 5);
        assert_eq!(
            f.tools.first().map(|t| t.name.as_str()),
            Some("mcp__fs__readFile")
        );
        assert!(!f.suggested);
        // One clear candidate: loaded at once, with a note.
        let f = search(&c, "creat_isue", 3);
        assert!(f.corrected && !f.suggested);
        assert!(search_body(&f, 0).contains("loaded the nearest name"));
        assert_eq!(referenced(&search_body(&f, 0)).len(), 1);
        // Nothing near: no suggestion, nothing loads.
        let f2 = search(&c, "zzzzzzzzzz", 3);
        assert!(f2.suggested && f2.tools.is_empty(), "{f2:?}");
        assert_eq!(
            f.tools.first().map(|t| t.name.as_str()),
            Some("mcp__github__create_issue")
        );
        assert!(
            search(&c, "secret", 3).tools.is_empty(),
            "hidden is never found"
        );
    }

    #[test]
    fn an_exact_name_loads_implicitly_and_checks_the_schema() {
        let c = github();
        let loaded = BTreeSet::new();
        let call = |l: &BTreeSet<String>, v: Value| bridge_call(&c, l, &v);
        let ok = json!({"name": "mcp__github__create_issue", "arguments": {"path": "x"}});
        // Not loaded yet: the exact name is enough (W18: 51 "not loaded" dead ends in 300/deferred).
        let want = (
            "mcp__github__create_issue".to_owned(),
            json!({"path": "x"}),
            true,
        );
        assert_eq!(call(&loaded, ok).unwrap(), want);
        let r = |n: &str, l: &BTreeSet<String>| resolve(&c, l, n).map(|(t, f)| (t.name.clone(), f));
        assert_eq!(
            r("mcp__github__create_issue", &loaded),
            Ok((want.0.clone(), true))
        );
        // The listed short name works too; once loaded, nothing more to record.
        let now = BTreeSet::from([want.0.clone()]);
        assert_eq!(r("create_issue", &now), Ok((want.0.clone(), false)));
        let short = json!({"name": "readFile", "arguments": {"path": "a"}});
        assert_eq!(call(&loaded, short).unwrap().0, "mcp__fs__readFile");
        // A schema error carries the schema, so one retry fixes the call.
        let bad = json!({"name": "create_issue", "arguments": {}});
        let e = call(&loaded, bad).unwrap_err();
        assert!(
            e.contains("arguments.path: required") && e.contains("schema: {"),
            "{e}"
        );
        assert!(e.len() < 600, "{}", e.len());
        let s =
            json!({"name": "mcp__github__create_issue", "arguments": "{\"path\":\"y\",\"n\":2}"});
        assert!(call(&loaded, s).is_ok());
        for (args, why) in [
            (json!({}), "arguments.path: required"),
            (json!({"path": 1}), "arguments.path: expected string"),
            (
                json!({"path": "x", "mode": "c"}),
                "arguments.mode: not one of",
            ),
            (
                json!({"path": "x", "n": 1.5}),
                "arguments.n: expected integer",
            ),
            (
                json!({"path": "x", "tags": ["a", 2]}),
                "arguments.tags[1]: expected string",
            ),
        ] {
            let v = json!({"name": "mcp__github__create_issue", "arguments": args});
            let e = call(&loaded, v).unwrap_err();
            assert!(e.contains(why), "{e}");
        }
        let e = call(&loaded, json!({"name": "mcp__github__create_isue"})).unwrap_err();
        assert!(e.contains("did you mean mcp__github__create_issue"), "{e}");
        assert!(
            call(&loaded, json!({"name": "secret"}))
                .unwrap_err()
                .starts_with("unknown")
        );
    }

    #[test]
    fn search_body_round_trips_names_and_caps_schemas() {
        let c = github();
        let f = search(&c, "repository", 3);
        let b = search_body(&f, 1);
        assert_eq!(referenced(&b).len(), 3);
        assert_eq!(b.matches("input_schema").count(), 1);
        let sugg = Found {
            tools: f.tools.clone(),
            suggested: true,
            corrected: false,
        };
        let s = search_body(&sugg, 3);
        assert!(referenced(&s).is_empty() && s.contains("did_you_mean"));
        assert!(referenced("plain text").is_empty());
        let bridge = search_tool().to_string().len() + call_tool().to_string().len();
        eprintln!("bridge definitions: {bridge} B");
        assert!(bridge <= 600, "{bridge}");
    }

    /// S4: every hit a word search returns carries its schema, the 4th and 5th too.
    #[test]
    fn every_returned_hit_has_its_schema() {
        let c = github();
        let (b, _) = search_call(
            &c,
            &json!({"query": "issue pull request repository"}),
            SEARCH_LIMIT,
        );
        let v: Value = serde_json::from_str(&b).unwrap();
        let hits = v["tools"].as_array().unwrap();
        assert_eq!(hits.len(), SEARCH_LIMIT, "{b}");
        assert!(hits.iter().all(|h| h["input_schema"].is_object()), "{b}");
    }

    fn arb_catalog() -> impl Strategy<Value = Catalog> {
        (
            prop::collection::vec(("[a-z]{1,8}", "[a-c]", "[ -~]{0,120}", 0..3usize), 0..60),
            prop::collection::btree_map("[a-c]", "[ -~]{0,100}", 0..3),
        )
            .prop_map(|(ts, gs)| {
                let ex = [Exposure::Direct, Exposure::Deferred, Exposure::Hidden];
                let tools = ts
                    .into_iter()
                    .map(|(n, g, d, e)| {
                        let x = ex.get(e).copied().unwrap_or_default();
                        tool(&format!("mcp__{g}__{n}"), &g, &d, x)
                    })
                    .collect();
                Catalog::new(gs, tools, &deferring())
            })
    }

    #[test]
    fn exposure_precedence_table() {
        use Exposure::{Deferred as F, Direct as D, Hidden as H};
        // (developer, user, project) -> effective
        let table = [
            (H, Some(D), None, H),
            (H, None, Some(D), H),
            (D, None, None, D),
            (F, Some(D), None, D),
            (D, Some(F), None, F),
            (D, Some(H), None, H),
            (D, None, Some(F), F),
            (F, None, Some(D), F),
            (F, Some(D), Some(F), F),
            (D, Some(H), Some(D), H),
            (F, Some(D), Some(D), D),
        ];
        for (dev, user, project, want) in table {
            assert_eq!(
                effective(dev, user, project),
                want,
                "{dev:?} {user:?} {project:?}"
            );
        }
        // Config hides `create_*` and the developer hides `secret`: neither is declared, listed,
        // found or loadable (the array never carries a hidden tool behind the bridge).
        let s = Settings {
            user: vec![Rule {
                pattern: "mcp__github__create_*".into(),
                exposure: Exposure::Hidden,
            }],
            ..deferring()
        };
        let mut tools: Vec<Tool> = github().tools().to_vec();
        tools
            .iter_mut()
            .filter(|t| t.name == "secret")
            .for_each(|t| t.exposure = Exposure::Hidden);
        let c = Catalog::new([], tools, &s);
        assert!(!c.loadable("mcp__github__create_issue") && !c.loadable("secret"));
        assert!(
            search(&c, "create_issue", 3)
                .tools
                .iter()
                .all(|t| !t.name.contains("create"))
        );
        assert!(!index(&c, 10_000, true).contains("create_issue"));
        let names: Vec<String> = c
            .declared()
            .iter()
            .map(|d| d["name"].as_str().unwrap().to_owned())
            .collect();
        assert!(
            !names.contains(&"mcp__github__create_issue".to_owned())
                && !names.contains(&"secret".to_owned())
        );
        // Hidden, even if a log names it loaded: the very text of an unknown tool (hole hunt #1).
        let loaded = BTreeSet::from(["mcp__github__create_issue".to_owned()]);
        let call = json!({"name": "mcp__github__create_issue", "arguments": {"path": "p"}});
        let masked = bridge_call(&c, &loaded, &call).unwrap_err();
        let none = json!({"name": "mcp__github__nothing_like_it", "arguments": {}});
        let unknown = bridge_call(&c, &BTreeSet::new(), &none).unwrap_err();
        assert!(
            masked.starts_with("unknown tool `mcp__github__create_issue`"),
            "{masked}"
        );
        assert!(!masked.contains("not loaded") && unknown.starts_with("unknown tool"));
        let by_short = json!({"name": "create_issue", "arguments": {"path": "p"}});
        let e = bridge_call(&c, &BTreeSet::new(), &by_short).unwrap_err();
        assert!(
            e.starts_with("unknown tool"),
            "a masked short name loads nothing: {e}"
        );
    }

    #[test]
    fn untrusted_descriptions_and_schemas_are_cleaned_and_capped() {
        let mut big = tool(
            "mcp__x__big",
            "x",
            &"a\u{1b}[31m\nb".repeat(1_000),
            Exposure::Direct,
        );
        big.schema = json!({"type": "object", "description": "y".repeat(SCHEMA_MAX)});
        let mut esc = tool("mcp__x__esc", "x", "ok\u{1b}", Exposure::Direct);
        esc.schema = json!({"type": "object", "properties": {"p\n": {"description": "z\u{7}"}}});
        let c = Catalog::new([], vec![big, esc], &Settings::default());
        let b = c.get("mcp__x__big").unwrap();
        assert!(b.description.len() <= DESC_MAX && b.description.ends_with("[truncated]"));
        assert!(!b.description.chars().any(char::is_control));
        assert!(
            b.schema["description"]
                .as_str()
                .unwrap()
                .starts_with("schema omitted")
        );
        let s = c.get("mcp__x__esc").unwrap().schema.to_string();
        assert!(!s.contains("\\n") && !s.contains("\\u0007"), "{s}");
        // Same input, same bytes.
        assert_eq!(
            c.declared(),
            Catalog::new([], c.tools().to_vec(), &Settings::default()).declared()
        );
    }

    #[test]
    fn a_group_name_query_lists_the_group() {
        let c = github();
        let (b, _) = search_call(&c, &json!({"query": "GitHub"}), 3);
        assert!(b.contains("\"list\"") && b.contains("\"pages\"") && referenced(&b).is_empty());
    }

    #[test]
    fn group_pages_list_without_loading() {
        let c = github();
        let p0: Value = serde_json::from_str(&group_page(&c, "github", 0, 300)).unwrap();
        let pages = p0["pages"].as_u64().unwrap();
        assert!(pages > 1, "{p0}");
        let mut seen = 0;
        for p in 0..pages {
            let body = group_page(&c, "github", p as usize, 300);
            assert!(referenced(&body).is_empty(), "a listing loads nothing");
            let v: Value = serde_json::from_str(&body).unwrap();
            seen += v["list"].as_array().unwrap().len();
        }
        assert_eq!(seen, 10);
        let unknown = group_page(&c, "nope", 0, 300);
        assert!(unknown.contains("unknown group") && unknown.contains("github"));
        let (via, _) = search_call(&c, &json!({"group": "fs"}), 3);
        assert!(via.contains("mcp__fs__readFile") && referenced(&via).is_empty());
        let (words, _) = search_call(&c, &json!({"query": "readFile"}), 0);
        assert_eq!(
            referenced(&words).first().map(String::as_str),
            Some("mcp__fs__readFile")
        );
    }

    #[test]
    fn loading_does_not_survive_a_summary() {
        use log10_proto::{Admin, Entry};
        let l = |t: &str| {
            Entry::Admin(Box::new(Admin::Loaded {
                tools: vec![t.into()],
            }))
        };
        let fold = || Entry::Fold {
            summary: "s".into(),
        };
        let mut log = vec![l("a"), fold(), l("b")];
        assert_eq!(loaded(&log), BTreeSet::from(["b".to_owned()]));
        log.push(fold());
        assert!(loaded(&log).is_empty());
    }

    proptest! {
        #[test]
        fn index_fits_and_is_deterministic(c in arb_catalog(), budget in 0usize..3000) {
            let a = index(&c, budget, true);
            prop_assert!(a.len() <= budget);
            prop_assert_eq!(a, index(&c.clone(), budget, true));
        }

        /// The index built in `new` gives the results of building the documents per query.
        #[test]
        fn cached_documents_equal_fresh_ones(c in arb_catalog(), q in "[ -~]{0,20}", limit in 0usize..8) {
            let tools: Vec<&Tool> = c.deferred().collect();
            let docs: Vec<Doc<'_>> = tools
                .iter()
                .map(|t| Doc { name: &t.name, short: short(t), description: &t.description })
                .collect();
            let r = rank::rank(&docs, &q, limit);
            let want = Found {
                tools: r.hits.iter().filter_map(|i| tools.get(*i).copied()).collect(),
                suggested: r.suggested,
                corrected: r.corrected,
            };
            prop_assert_eq!(search(&c, &q, limit), want);
            let ql: String = q.to_lowercase().chars().take(64).collect();
            let max = (ql.chars().count() / 3).max(2);
            let mut near: Vec<(usize, &Tool)> = tools
                .iter()
                .map(|t| (distance(&ql, &short(t).to_lowercase()).min(distance(&ql, &t.name.to_lowercase())), *t))
                .filter(|(d, _)| *d <= max)
                .collect();
            near.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
            prop_assert_eq!(near_d(&c, &q), near);
        }

        #[test]
        fn search_is_deterministic(c in arb_catalog(), q in "[ -~]{0,20}", limit in 0usize..8) {
            let a: Vec<String> = search(&c, &q, limit).tools.iter().map(|t| t.name.clone()).collect();
            let b: Vec<String> = search(&c, &q, limit).tools.iter().map(|t| t.name.clone()).collect();
            prop_assert!(a.len() <= limit);
            prop_assert_eq!(a, b);
        }
    }
}
