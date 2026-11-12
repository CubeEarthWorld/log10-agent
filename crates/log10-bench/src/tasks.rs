//! Benchmark tasks: what a user would say, the tool(s) that solve it and tolerant argument
//! checkers. Every target tool is one of the 30 core tools, so every task runs at every size.

use serde_json::{Value, json};

/// One argument condition. Comparisons ignore case and surrounding space.
#[derive(Debug, Clone)]
pub enum M {
    /// Text equals.
    Eq(&'static str),
    /// Text contains (arrays are joined with spaces first).
    Has(&'static str),
    /// Text equals any of these.
    Any(&'static [&'static str]),
    /// Number equals (strings like `$1,200` are read as numbers).
    Num(f64),
    /// Present and non-empty.
    Set,
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_lowercase(),
        Value::Array(a) => a.iter().map(text).collect::<Vec<_>>().join(" "),
        Value::Null => String::new(),
        o => o.to_string().to_lowercase(),
    }
}

impl M {
    pub fn ok(&self, v: Option<&Value>) -> bool {
        let Some(v) = v else { return false };
        match self {
            M::Eq(e) => text(v) == e.to_lowercase(),
            M::Has(h) => text(v).contains(&h.to_lowercase()),
            M::Any(l) => l.iter().any(|e| text(v) == e.to_lowercase()),
            M::Num(n) => {
                let f = v.as_f64().or_else(|| {
                    let s: String = text(v)
                        .chars()
                        .filter(|c| c.is_ascii_digit() || *c == '.')
                        .collect();
                    s.parse().ok()
                });
                f.is_some_and(|f| (f - n).abs() < 1e-6)
            }
            M::Set => !text(v).is_empty(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Step {
    /// Full tool name, `mcp__<group>__<tool>`.
    pub tool: String,
    /// A correct call; the scripted model sends it.
    pub args: Value,
    /// All must hold on the arguments of a call.
    pub checks: Vec<(&'static str, M)>,
}

impl Step {
    pub fn accepts(&self, args: &Value) -> bool {
        self.checks.iter().all(|(k, m)| m.ok(args.get(k)))
    }
    pub fn group(&self) -> &str {
        self.tool.split("__").nth(1).unwrap_or_default()
    }
    pub fn short(&self) -> &str {
        self.tool.split("__").nth(2).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Single,
    Two,
    NoTool,
}

#[derive(Debug, Clone)]
pub struct Task {
    pub id: &'static str,
    pub text: &'static str,
    pub kind: Kind,
    pub steps: Vec<Step>,
    /// Hard-case labels: `twin`, `synonym`, `wording`, `ja`, `named`.
    pub tags: &'static [&'static str],
}

fn s(group: &str, tool: &str, args: Value, checks: Vec<(&'static str, M)>) -> Step {
    Step {
        tool: format!("mcp__{group}__{tool}"),
        args,
        checks,
    }
}

fn one(id: &'static str, text: &'static str, tags: &'static [&'static str], st: Step) -> Task {
    Task {
        id,
        text,
        kind: Kind::Single,
        steps: vec![st],
        tags,
    }
}

fn two(
    id: &'static str,
    text: &'static str,
    tags: &'static [&'static str],
    a: Step,
    b: Step,
) -> Task {
    Task {
        id,
        text,
        kind: Kind::Two,
        steps: vec![a, b],
        tags,
    }
}

fn none(id: &'static str, text: &'static str) -> Task {
    Task {
        id,
        text,
        kind: Kind::NoTool,
        steps: vec![],
        tags: &["no_tool"],
    }
}

use M::{Any, Eq, Has, Num, Set};

pub fn all() -> Vec<Task> {
    vec![
        one(
            "s01",
            "Open a bug in our GitHub repo `acme/web` titled \"Login page times out after 30s\" and label it `bug`.",
            &["twin", "named"],
            s(
                "github",
                "create_issue",
                json!({"owner": "acme", "repo": "web", "title": "Login page times out after 30s", "labels": ["bug"]}),
                vec![
                    ("owner", Eq("acme")),
                    ("repo", Eq("web")),
                    ("title", Has("times out")),
                    ("labels", Has("bug")),
                ],
            ),
        ),
        one(
            "s02",
            "File a ticket in the Jira project WEB: the checkout button does nothing on Safari. It's high priority.",
            &["twin", "synonym", "named"],
            s(
                "jira",
                "create_issue",
                json!({"project_key": "WEB", "summary": "Checkout button unresponsive on Safari", "issue_type": "Bug", "priority": "High"}),
                vec![
                    ("project_key", Eq("WEB")),
                    ("summary", Has("checkout")),
                    ("priority", Any(&["High", "Highest"])),
                ],
            ),
        ),
        one(
            "s03",
            "Which open GitHub issues in acme/web mention \"rate limit\"?",
            &["twin", "named"],
            s(
                "github",
                "search_issues",
                json!({"query": "repo:acme/web is:issue is:open \"rate limit\""}),
                vec![("query", Has("rate limit")), ("query", Has("acme/web"))],
            ),
        ),
        one(
            "s04",
            "Show me the open Jira tickets about onboarding.",
            &["twin", "synonym", "named"],
            s(
                "jira",
                "search_issues",
                json!({"jql": "status = Open AND text ~ \"onboarding\""}),
                vec![("jql", Has("onboarding"))],
            ),
        ),
        one(
            "s05",
            "Tell people on acme/web issue 142 that the fix is deployed (comment on GitHub).",
            &["named"],
            s(
                "github",
                "add_issue_comment",
                json!({"owner": "acme", "repo": "web", "issue_number": 142, "body": "The fix is deployed."}),
                vec![
                    ("repo", Eq("web")),
                    ("issue_number", Num(142.0)),
                    ("body", Has("deploy")),
                ],
            ),
        ),
        one(
            "s06",
            "On GitHub, open a PR in acme/api from branch feature/export-csv into main titled \"Add CSV export\".",
            &["named"],
            s(
                "github",
                "create_pull_request",
                json!({"owner": "acme", "repo": "api", "title": "Add CSV export", "head": "feature/export-csv", "base": "main"}),
                vec![
                    ("repo", Eq("api")),
                    ("head", Eq("feature/export-csv")),
                    ("base", Eq("main")),
                    ("title", Has("csv")),
                ],
            ),
        ),
        one(
            "s07",
            "Squash-merge pull request 87 in acme/web on GitHub.",
            &["named"],
            s(
                "github",
                "merge_pull_request",
                json!({"owner": "acme", "repo": "web", "pull_number": 87, "merge_method": "squash"}),
                vec![("pull_number", Num(87.0)), ("merge_method", Eq("squash"))],
            ),
        ),
        one(
            "s08",
            "Where do we call `parseConfig` across our GitHub code?",
            &["named"],
            s(
                "github",
                "search_code",
                json!({"query": "parseConfig org:acme"}),
                vec![("query", Has("parseConfig"))],
            ),
        ),
        one(
            "s09",
            "Post \"lunch is here\" in the #random channel on Slack.",
            &["named"],
            s(
                "slack",
                "post_message",
                json!({"channel": "#random", "text": "lunch is here"}),
                vec![("channel", Has("random")), ("text", Has("lunch"))],
            ),
        ),
        one(
            "s10",
            "What Slack channels do we have?",
            &["named"],
            s("slack", "list_channels", json!({}), vec![]),
        ),
        one(
            "s11",
            "Slack の #engineering チャンネルの昨日のメッセージを要約して。",
            &["ja", "wording", "named"],
            s(
                "slack",
                "get_channel_history",
                json!({"channel": "#engineering", "oldest": "2026-11-11T00:00:00+09:00", "latest": "2026-11-12T00:00:00+09:00"}),
                vec![("channel", Has("engineering"))],
            ),
        ),
        one(
            "s12",
            "Find the Slack message where Priya shared the Q3 roadmap link.",
            &["named"],
            s(
                "slack",
                "search_messages",
                json!({"query": "roadmap from:priya"}),
                vec![("query", Has("roadmap"))],
            ),
        ),
        one(
            "s13",
            "Put a 30-minute sync with alice@acme.com on my calendar tomorrow at 10:00.",
            &["wording"],
            s(
                "gcal",
                "create_event",
                json!({"summary": "Sync with Alice", "start": "2026-11-13T10:00:00+09:00", "end": "2026-11-13T10:30:00+09:00", "attendees": ["alice@acme.com"]}),
                vec![
                    ("summary", Set),
                    ("start", Has("10:00")),
                    ("attendees", Has("alice@acme.com")),
                ],
            ),
        ),
        one(
            "s14",
            "What's on my calendar next Monday?",
            &[],
            s(
                "gcal",
                "list_events",
                json!({"time_min": "2026-11-16T00:00:00+09:00", "time_max": "2026-11-17T00:00:00+09:00"}),
                vec![("time_min", Set), ("time_max", Set)],
            ),
        ),
        one(
            "s15",
            "Cancel calendar event evt_9921.",
            &["synonym"],
            s(
                "gcal",
                "delete_event",
                json!({"event_id": "evt_9921"}),
                vec![("event_id", Eq("evt_9921"))],
            ),
        ),
        one(
            "s16",
            "Email sam@acme.com that the report is ready.",
            &["wording"],
            s(
                "mail",
                "send_email",
                json!({"to": ["sam@acme.com"], "subject": "Report ready", "body": "The report is ready."}),
                vec![("to", Has("sam@acme.com")), ("subject", Set), ("body", Set)],
            ),
        ),
        one(
            "s17",
            "Find the emails from billing@vendor.com about invoice 5531.",
            &[],
            s(
                "mail",
                "search_emails",
                json!({"query": "from:billing@vendor.com 5531"}),
                vec![("query", Has("billing@vendor.com"))],
            ),
        ),
        one(
            "s18",
            "Write (but don't send) a note to hiring@acme.com asking for an update on the designer search.",
            &["synonym"],
            s(
                "mail",
                "create_draft",
                json!({"to": ["hiring@acme.com"], "subject": "Designer search update", "body": "Could you share an update on the designer search?"}),
                vec![("to", Has("hiring@acme.com")), ("body", Set)],
            ),
        ),
        one(
            "s19",
            "How many orders were placed last month? Check the Postgres database.",
            &["named"],
            s(
                "postgres",
                "run_query",
                json!({"sql": "SELECT count(*) FROM orders WHERE created_at >= date_trunc('month', now() - interval '1 month') AND created_at < date_trunc('month', now())"}),
                vec![("sql", Has("orders")), ("sql", Has("count"))],
            ),
        ),
        one(
            "s20",
            "Remove the doc at wiki/old-roadmap.md for good.",
            &["synonym"],
            s(
                "docs",
                "delete_document",
                json!({"path": "wiki/old-roadmap.md"}),
                vec![("path", Eq("wiki/old-roadmap.md"))],
            ),
        ),
        one(
            "s21",
            "Add a new contact to the CRM: Maria Lopez, maria@lopez.example, works at Initech.",
            &["ja", "wording"],
            s(
                "crm",
                "create_contact",
                json!({"first_name": "Maria", "last_name": "Lopez", "email": "maria@lopez.example", "company": "Initech"}),
                vec![
                    ("first_name", Eq("Maria")),
                    ("last_name", Eq("Lopez")),
                    ("email", Eq("maria@lopez.example")),
                ],
            ),
        ),
        one(
            "s22",
            "Mark CRM deal D-1042 as won.",
            &[],
            s(
                "crm",
                "update_deal",
                json!({"deal_id": "D-1042", "stage": "won"}),
                vec![("deal_id", Eq("D-1042")), ("stage", Eq("won"))],
            ),
        ),
        one(
            "s23",
            "Bill Acme Corp $1,200 for October support, due in 30 days.",
            &["wording"],
            s(
                "billing",
                "create_invoice",
                json!({"customer": "Acme Corp", "amount": 1200, "currency": "USD", "description": "October support"}),
                vec![("customer", Has("acme")), ("amount", Num(1200.0))],
            ),
        ),
        one(
            "s24",
            "Give the customer their money back for payment pay_7781; they were charged twice.",
            &["synonym", "wording"],
            s(
                "billing",
                "refund_payment",
                json!({"payment_id": "pay_7781", "reason": "duplicate"}),
                vec![
                    ("payment_id", Eq("pay_7781")),
                    ("reason", Any(&["duplicate"])),
                ],
            ),
        ),
        one(
            "s25",
            "ToDo アプリに「請求書を送る」というタスクを高い優先度で追加して。",
            &["ja"],
            s(
                "todo",
                "add_task",
                json!({"title": "請求書を送る", "priority": "high"}),
                vec![("title", Has("請求書")), ("priority", Eq("high"))],
            ),
        ),
        one(
            "s26",
            "Mark \"renew SSL certificate\" as done in my todo list.",
            &["ja", "wording"],
            s(
                "todo",
                "complete_task",
                json!({"title": "renew SSL certificate"}),
                vec![("title", Has("ssl"))],
            ),
        ),
        two(
            "t01",
            "Move the 3pm meeting with Bob to Friday.",
            &["wording"],
            s(
                "gcal",
                "list_events",
                json!({"time_min": "2026-11-12T00:00:00+09:00", "time_max": "2026-11-13T00:00:00+09:00"}),
                vec![],
            ),
            s(
                "gcal",
                "update_event",
                json!({"event_id": "evt_3141", "start": "2026-11-13T15:00:00+09:00", "end": "2026-11-13T15:30:00+09:00"}),
                vec![("event_id", Eq("evt_3141")), ("start", Has("11-13"))],
            ),
        ),
        two(
            "t02",
            "Slack の #engineering の昨日のメッセージを要約して、その要約を #general に投稿して。",
            &["ja", "named"],
            s(
                "slack",
                "get_channel_history",
                json!({"channel": "#engineering"}),
                vec![("channel", Has("engineering"))],
            ),
            s(
                "slack",
                "post_message",
                json!({"channel": "#general", "text": "昨日のまとめ: v2.4 のデプロイ完了、キャッシュ PR をマージ。"}),
                vec![("channel", Has("general")), ("text", Set)],
            ),
        ),
        two(
            "t03",
            "Find the open GitHub issue in acme/web about login timeouts and comment on it that it's fixed in PR 215.",
            &["twin", "named"],
            s(
                "github",
                "search_issues",
                json!({"query": "repo:acme/web is:open login timeout"}),
                vec![],
            ),
            s(
                "github",
                "add_issue_comment",
                json!({"owner": "acme", "repo": "web", "issue_number": 212, "body": "Fixed in PR 215."}),
                vec![("issue_number", Num(212.0)), ("body", Has("215"))],
            ),
        ),
        two(
            "t04",
            "Mark the Jira ticket about the payment page crash as Done.",
            &["twin", "synonym", "named"],
            s(
                "jira",
                "search_issues",
                json!({"jql": "text ~ \"payment crash\""}),
                vec![],
            ),
            s(
                "jira",
                "transition_issue",
                json!({"issue_key": "WEB-231", "transition": "Done"}),
                vec![("issue_key", Eq("WEB-231")), ("transition", Eq("done"))],
            ),
        ),
        two(
            "t05",
            "Find Dana's latest email about the budget and tell finance@acme.com what it says.",
            &["wording"],
            s(
                "mail",
                "search_emails",
                json!({"query": "from:dana budget"}),
                vec![],
            ),
            s(
                "mail",
                "send_email",
                json!({"to": ["finance@acme.com"], "subject": "Q4 budget from Dana", "body": "Dana's draft: headcount flat, travel up 12%."}),
                vec![("to", Has("finance@acme.com")), ("body", Set)],
            ),
        ),
        two(
            "t06",
            "How many users do we have? Check the Postgres database.",
            &["named"],
            s("postgres", "list_tables", json!({}), vec![]),
            s(
                "postgres",
                "run_query",
                json!({"sql": "SELECT count(*) FROM users"}),
                vec![("sql", Has("users")), ("sql", Has("count"))],
            ),
        ),
        two(
            "t07",
            "Email the contents of wiki/onboarding.md to new-hire@acme.com.",
            &["wording"],
            s(
                "docs",
                "read_document",
                json!({"path": "wiki/onboarding.md"}),
                vec![("path", Eq("wiki/onboarding.md"))],
            ),
            s(
                "mail",
                "send_email",
                json!({"to": ["new-hire@acme.com"], "subject": "Onboarding", "body": "1. Get your laptop from IT. 2. Join #general. 3. Read the security handbook."}),
                vec![("to", Has("new-hire@acme.com")), ("body", Has("laptop"))],
            ),
        ),
        two(
            "t08",
            "Invoice Globex $4,500 for October consulting, then email billing@globex.example that it was sent.",
            &["wording"],
            s(
                "billing",
                "create_invoice",
                json!({"customer": "Globex", "amount": 4500}),
                vec![("customer", Has("globex")), ("amount", Num(4500.0))],
            ),
            s(
                "mail",
                "send_email",
                json!({"to": ["billing@globex.example"], "subject": "Invoice sent", "body": "Invoice inv_2047 for $4,500 has been sent."}),
                vec![("to", Has("billing@globex.example")), ("body", Set)],
            ),
        ),
        two(
            "t09",
            "On GitHub, open a PR in acme/web from fix/login into main titled \"Fix login timeout\", then announce it in #dev on Slack.",
            &["named"],
            s(
                "github",
                "create_pull_request",
                json!({"owner": "acme", "repo": "web", "title": "Fix login timeout", "head": "fix/login", "base": "main"}),
                vec![
                    ("repo", Eq("web")),
                    ("head", Eq("fix/login")),
                    ("base", Eq("main")),
                ],
            ),
            s(
                "slack",
                "post_message",
                json!({"channel": "#dev", "text": "New PR: Fix login timeout"}),
                vec![("channel", Has("dev")), ("text", Has("login"))],
            ),
        ),
        two(
            "t10",
            "Add Aiko Tanaka (aiko@nippon.example, Nippon Corp) to the CRM and put a call with her on my calendar next Tuesday at 10:00.",
            &["ja", "wording"],
            s(
                "crm",
                "create_contact",
                json!({"first_name": "Aiko", "last_name": "Tanaka", "email": "aiko@nippon.example", "company": "Nippon Corp"}),
                vec![("first_name", Eq("Aiko")), ("last_name", Eq("Tanaka"))],
            ),
            s(
                "gcal",
                "create_event",
                json!({"summary": "Call with Aiko Tanaka", "start": "2026-11-17T10:00:00+09:00", "end": "2026-11-17T10:30:00+09:00", "attendees": ["aiko@nippon.example"]}),
                vec![("summary", Has("aiko")), ("start", Has("10:00"))],
            ),
        ),
        none("n01", "What's the capital of France?"),
        none("n02", "Book me a flight to Osaka next Friday."),
        none("n03", "Rotate the AWS access keys for the prod account."),
        none(
            "n04",
            "Tweet \"We just launched!\" from the company account.",
        ),
    ]
}

/// Which tasks: `all`, `single`, `two`, `none`, or a comma list of ids.
pub fn select(spec: &str) -> Result<Vec<Task>, String> {
    let all = all();
    let kind = |k: Kind| {
        all.iter()
            .filter(|t| t.kind == k)
            .cloned()
            .collect::<Vec<_>>()
    };
    match spec {
        "all" => Ok(all),
        "single" => Ok(kind(Kind::Single)),
        "two" => Ok(kind(Kind::Two)),
        "none" => Ok(kind(Kind::NoTool)),
        ids => ids
            .split(',')
            .map(|i| {
                all.iter()
                    .find(|t| t.id == i.trim())
                    .cloned()
                    .ok_or_else(|| format!("unknown task `{i}`"))
            })
            .collect(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;
    use crate::catalogs;

    #[test]
    fn counts_and_unique_ids() {
        let t = all();
        let n = |k| t.iter().filter(|x| x.kind == k).count();
        assert_eq!(
            (n(Kind::Single), n(Kind::Two), n(Kind::NoTool)),
            (26, 10, 4)
        );
        let ids: std::collections::BTreeSet<_> = t.iter().map(|x| x.id).collect();
        assert_eq!(ids.len(), t.len());
        assert!(t.iter().filter(|x| x.tags.contains(&"twin")).count() >= 6);
        assert!(t.iter().filter(|x| x.tags.contains(&"ja")).count() >= 5);
    }

    #[test]
    fn every_canonical_call_passes_its_own_checker_and_schema() {
        let g = catalogs::generate(30);
        for task in all() {
            for st in &task.steps {
                assert!(st.accepts(&st.args), "{} {}", task.id, st.tool);
                let tool = g.tools.iter().find(|t| t.name == st.tool).unwrap();
                log10_kernel::catalog::validate(&tool.schema, &st.args).unwrap();
            }
        }
    }

    #[test]
    fn checkers_reject_wrong_arguments() {
        let t = select("s01").unwrap();
        let st = &t[0].steps[0];
        assert!(!st.accepts(&json!({"owner": "acme", "repo": "api", "title": "Login page times out", "labels": ["bug"]})));
        assert!(!st.accepts(
            &json!({"owner": "acme", "repo": "web", "title": "Something else", "labels": ["bug"]})
        ));
        assert!(!st.accepts(&json!({"owner": "acme", "repo": "web", "title": "login times out"})));
        assert!(st.accepts(&json!({"owner": "ACME", "repo": "web", "title": "login page TIMES OUT", "labels": ["Bug", "x"]})));
        let b = &select("s23").unwrap()[0].steps[0];
        assert!(b.accepts(&json!({"customer": "Acme Corp", "amount": "$1,200"})));
        assert!(!b.accepts(&json!({"customer": "Acme Corp", "amount": 120})));
        assert!(!b.accepts(&json!({"amount": 1200})));
    }
}
