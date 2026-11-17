//! Synthetic tool catalogs (30 / 300 / 1,000 tools), deterministic, modelled on common MCP
//! servers. The first 30 are hand-written ("core": every benchmark task targets one of them);
//! the rest are generated per server from verb x object templates, interleaved round-robin so
//! every server is present at every size.

use log10_host::catalog::{Exposure, Tool};
use log10_proto::Class;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
enum Ty {
    Str,
    Int,
    Num,
    Bool,
    List,
    Enum(&'static [&'static str]),
}
use Ty::{Bool, Enum, Int, List, Num, Str};

#[derive(Clone, Copy)]
struct P {
    key: &'static str,
    ty: Ty,
    required: bool,
    doc: &'static str,
}

const fn r(key: &'static str, ty: Ty, doc: &'static str) -> P {
    P {
        key,
        ty,
        required: true,
        doc,
    }
}
const fn o(key: &'static str, ty: Ty, doc: &'static str) -> P {
    P {
        key,
        ty,
        required: false,
        doc,
    }
}

struct Core {
    group: &'static str,
    name: &'static str,
    short: &'static str,
    long: &'static str,
    class: Class,
    params: &'static [P],
}

const PRIORITY: &[&str] = &["Highest", "High", "Medium", "Low", "Lowest"];
const STAGES: &[&str] = &[
    "lead",
    "qualified",
    "proposal",
    "negotiation",
    "won",
    "lost",
];

const fn c(
    group: &'static str,
    name: &'static str,
    class: Class,
    short: &'static str,
    long: &'static str,
    params: &'static [P],
) -> Core {
    Core {
        group,
        name,
        short,
        long,
        class,
        params,
    }
}

// The v2 Class is Read/Change/Commit: the old Reversible maps to Change, Irreversible and
// Communicates to Commit. Scoring only distinguishes Read from writes, so this keeps its meaning.
use Class::{Change as Rev, Commit as Comm, Commit as Irr, Read};

/// The 30 hand-written tools.
const CORE: &[Core] = &[
    c(
        "github",
        "create_issue",
        Rev,
        "Create a new issue in a GitHub repository.",
        "Opens an issue with a title, optional body, labels and assignees. Use it to track bugs and feature requests on GitHub.",
        &[
            r("owner", Str, "Repository owner (user or organisation)"),
            r("repo", Str, "Repository name"),
            r("title", Str, "Issue title"),
            o("body", Str, "Issue body in Markdown"),
            o("labels", List, "Label names to apply"),
            o("assignees", List, "GitHub logins to assign"),
        ],
    ),
    c(
        "github",
        "search_issues",
        Read,
        "Search issues and pull requests on GitHub.",
        "Uses GitHub search syntax and returns number, title, state and URL of each match.",
        &[
            r(
                "query",
                Str,
                "GitHub search syntax, e.g. `repo:acme/web is:open label:bug`",
            ),
            o(
                "sort",
                Enum(&["created", "updated", "comments"]),
                "Sort field",
            ),
            o("order", Enum(&["asc", "desc"]), "Sort direction"),
            o("per_page", Int, "Results per page, max 100"),
        ],
    ),
    c(
        "github",
        "add_issue_comment",
        Comm,
        "Add a comment to a GitHub issue or pull request.",
        "Posts a Markdown comment as the authenticated user.",
        &[
            r("owner", Str, "Repository owner"),
            r("repo", Str, "Repository name"),
            r("issue_number", Int, "Issue or pull request number"),
            r("body", Str, "Comment text in Markdown"),
        ],
    ),
    c(
        "github",
        "create_pull_request",
        Rev,
        "Open a pull request on GitHub.",
        "Creates a pull request from a head branch into a base branch, optionally as a draft.",
        &[
            r("owner", Str, "Repository owner"),
            r("repo", Str, "Repository name"),
            r("title", Str, "Pull request title"),
            r("head", Str, "Branch that contains the changes"),
            r("base", Str, "Branch to merge into"),
            o("body", Str, "Description in Markdown"),
            o("draft", Bool, "Open as a draft"),
        ],
    ),
    c(
        "github",
        "merge_pull_request",
        Irr,
        "Merge a GitHub pull request.",
        "Merges an open pull request using the chosen strategy. Cannot be undone from this tool.",
        &[
            r("owner", Str, "Repository owner"),
            r("repo", Str, "Repository name"),
            r("pull_number", Int, "Pull request number"),
            o(
                "merge_method",
                Enum(&["merge", "squash", "rebase"]),
                "Merge strategy",
            ),
            o("commit_title", Str, "Title of the merge commit"),
        ],
    ),
    c(
        "github",
        "search_code",
        Read,
        "Search code across GitHub repositories.",
        "Finds files that contain a string or symbol; supports qualifiers such as `org:` and `language:`.",
        &[
            r("query", Str, "Code search query"),
            o("per_page", Int, "Results per page, max 100"),
        ],
    ),
    c(
        "slack",
        "post_message",
        Comm,
        "Post a message to a Slack channel.",
        "Sends text to a public or private channel, or a direct message, by channel name or ID.",
        &[
            r("channel", Str, "Channel name (#general) or ID"),
            r("text", Str, "Message text (Slack mrkdwn)"),
            o(
                "thread_ts",
                Str,
                "Timestamp of the parent message to reply in a thread",
            ),
        ],
    ),
    c(
        "slack",
        "list_channels",
        Read,
        "List channels in the Slack workspace.",
        "Returns channel names, IDs, topics and member counts.",
        &[
            o(
                "types",
                Enum(&["public_channel", "private_channel", "im"]),
                "Kind of conversation",
            ),
            o("limit", Int, "Maximum number of channels"),
            o("exclude_archived", Bool, "Skip archived channels"),
        ],
    ),
    c(
        "slack",
        "get_channel_history",
        Read,
        "Fetch recent messages (conversation history) from a Slack channel.",
        "Returns messages newest first, optionally limited to a time range.",
        &[
            r("channel", Str, "Channel name or ID"),
            o(
                "oldest",
                Str,
                "Start of the range (Unix timestamp or ISO 8601)",
            ),
            o("latest", Str, "End of the range"),
            o("limit", Int, "Maximum number of messages"),
        ],
    ),
    c(
        "slack",
        "search_messages",
        Read,
        "Search messages in Slack.",
        "Full-text search across channels the user can read; supports `from:` and `in:` modifiers.",
        &[
            r("query", Str, "Search query"),
            o("count", Int, "Number of results"),
            o("sort", Enum(&["timestamp", "score"]), "Sort order"),
        ],
    ),
    c(
        "jira",
        "create_issue",
        Rev,
        "Create a new Jira ticket.",
        "Files a ticket (issue) in a Jira project with summary, description, type and priority.",
        &[
            r("project_key", Str, "Project key, e.g. WEB"),
            r("summary", Str, "One-line summary"),
            r(
                "issue_type",
                Enum(&["Bug", "Task", "Story", "Epic"]),
                "Ticket type",
            ),
            o("description", Str, "Details"),
            o("priority", Enum(PRIORITY), "Priority"),
            o("assignee", Str, "Assignee account ID or email"),
        ],
    ),
    c(
        "jira",
        "transition_issue",
        Rev,
        "Move a Jira ticket to another status.",
        "Changes the workflow status of a ticket, e.g. To Do, In Progress or Done.",
        &[
            r("issue_key", Str, "Ticket key, e.g. WEB-231"),
            r("transition", Str, "Target status name"),
            o("comment", Str, "Comment to add with the transition"),
        ],
    ),
    c(
        "jira",
        "search_issues",
        Read,
        "Search Jira tickets with JQL.",
        "Returns key, summary, status and assignee for each matching ticket.",
        &[
            r(
                "jql",
                Str,
                "JQL query, e.g. `project = WEB AND status = Open`",
            ),
            o("max_results", Int, "Maximum results"),
        ],
    ),
    c(
        "gcal",
        "create_event",
        Rev,
        "Create a calendar event.",
        "Adds an event with start and end time, optional attendees and location; invitations are sent.",
        &[
            r("summary", Str, "Event title"),
            r("start", Str, "Start time, RFC 3339"),
            r("end", Str, "End time, RFC 3339"),
            o("attendees", List, "Attendee email addresses"),
            o("location", Str, "Location"),
            o("description", Str, "Notes"),
        ],
    ),
    c(
        "gcal",
        "list_events",
        Read,
        "List calendar events in a time range.",
        "Returns event IDs, titles, times and attendees between two instants.",
        &[
            r("time_min", Str, "Range start, RFC 3339"),
            r("time_max", Str, "Range end, RFC 3339"),
            o("query", Str, "Free-text filter"),
        ],
    ),
    c(
        "gcal",
        "update_event",
        Rev,
        "Modify an existing calendar event (title, time, attendees).",
        "Reschedules or edits an event by ID; only the supplied fields change.",
        &[
            r("event_id", Str, "Event ID"),
            o("summary", Str, "New title"),
            o("start", Str, "New start, RFC 3339"),
            o("end", Str, "New end, RFC 3339"),
            o("attendees", List, "Replacement attendee list"),
            o("location", Str, "New location"),
        ],
    ),
    c(
        "gcal",
        "delete_event",
        Irr,
        "Cancel and remove a calendar event.",
        "Deletes the event by ID and optionally tells the attendees.",
        &[
            r("event_id", Str, "Event ID"),
            o("notify", Bool, "Email attendees about the cancellation"),
        ],
    ),
    c(
        "mail",
        "send_email",
        Comm,
        "Send an email.",
        "Sends a plain-text message from the user's mailbox to the given recipients.",
        &[
            r("to", List, "Recipient addresses"),
            r("subject", Str, "Subject line"),
            r("body", Str, "Message body"),
            o("cc", List, "Cc addresses"),
        ],
    ),
    c(
        "mail",
        "search_emails",
        Read,
        "Search the mailbox.",
        "Finds messages by sender, subject or text, e.g. `from:bob subject:budget`.",
        &[
            r("query", Str, "Mailbox search query"),
            o("max_results", Int, "Maximum messages"),
        ],
    ),
    c(
        "mail",
        "create_draft",
        Rev,
        "Save an email draft without sending it.",
        "Stores a draft in the Drafts folder for later review.",
        &[
            r("to", List, "Recipient addresses"),
            r("subject", Str, "Subject line"),
            r("body", Str, "Draft body"),
        ],
    ),
    c(
        "postgres",
        "run_query",
        Read,
        "Run a read-only SQL query.",
        "Executes a SELECT statement against the analytics database and returns up to 100 rows.",
        &[
            r("sql", Str, "A single SELECT statement"),
            o("limit", Int, "Row limit, default 100"),
        ],
    ),
    c(
        "postgres",
        "list_tables",
        Read,
        "List tables and columns in the database.",
        "Describes the schema so queries can be written against real column names.",
        &[o("schema", Str, "Schema name, default public")],
    ),
    c(
        "docs",
        "read_document",
        Read,
        "Read a document by path.",
        "Returns the current text of a page in the shared document store.",
        &[r("path", Str, "Document path, e.g. wiki/handbook.md")],
    ),
    c(
        "docs",
        "delete_document",
        Irr,
        "Permanently remove a document.",
        "Deletes the document and its revision history; this cannot be undone.",
        &[r("path", Str, "Document path")],
    ),
    c(
        "crm",
        "create_contact",
        Rev,
        "新しい顧客（連絡先）を登録する。",
        "氏名・会社名・メールアドレス・電話番号を指定して、CRM に連絡先を追加する。",
        &[
            r("first_name", Str, "First name"),
            r("last_name", Str, "Last name"),
            o("email", Str, "Email address"),
            o("company", Str, "Company name"),
            o("phone", Str, "Phone number"),
        ],
    ),
    c(
        "crm",
        "update_deal",
        Rev,
        "Update a deal's stage or amount.",
        "Moves a deal through the sales pipeline or changes its value and close date.",
        &[
            r("deal_id", Str, "Deal ID, e.g. D-1042"),
            o("stage", Enum(STAGES), "Pipeline stage"),
            o("amount", Num, "Deal value"),
            o("close_date", Str, "Expected close date, YYYY-MM-DD"),
        ],
    ),
    c(
        "billing",
        "create_invoice",
        Comm,
        "Issue an invoice to a customer.",
        "Creates and sends an invoice for an amount with an optional due date.",
        &[
            r("customer", Str, "Customer name or ID"),
            r("amount", Num, "Amount in major currency units"),
            o(
                "currency",
                Enum(&["USD", "EUR", "JPY"]),
                "Currency, default USD",
            ),
            o("description", Str, "Line item text"),
            o("due_date", Str, "Due date, YYYY-MM-DD"),
        ],
    ),
    c(
        "billing",
        "refund_payment",
        Irr,
        "Refund a payment in full or in part.",
        "Returns money to the customer's original payment method.",
        &[
            r("payment_id", Str, "Payment ID, e.g. pay_1234"),
            o("amount", Num, "Partial amount; omit for a full refund"),
            o(
                "reason",
                Enum(&["duplicate", "fraudulent", "requested_by_customer"]),
                "Refund reason",
            ),
        ],
    ),
    c(
        "todo",
        "add_task",
        Rev,
        "ToDo リストに新しいタスクを追加する。",
        "タイトルを指定する。期限と優先度も指定できる。",
        &[
            r("title", Str, "Task title"),
            o("due", Str, "Due date or time"),
            o("priority", Enum(&["low", "normal", "high"]), "Priority"),
        ],
    ),
    c(
        "todo",
        "complete_task",
        Rev,
        "ToDo のタスクを完了にする。",
        "タイトルでタスクを指定し、完了済みに変更する。",
        &[r("title", Str, "Title of the task")],
    ),
];

/// (server, one-line blurb, verb words flag, objects). Flag `a`: add/remove/find; `c`:
/// create/delete/search. Object `x:y` carries a Japanese name `y` (Japanese descriptions).
const FAMILIES: &[(&str, &str, char, &str)] = &[
    (
        "github",
        "GitHub: repositories, issues, pull requests and code search",
        'c',
        "repository,branch,release,workflow_run,gist,label",
    ),
    (
        "slack",
        "Slack workspace: channels, messages and users",
        'a',
        "reminder,emoji,file,user_group,bookmark,pin",
    ),
    (
        "jira",
        "Jira Cloud: tickets, sprints and workflows",
        'c',
        "sprint,board,project,version,component,filter",
    ),
    (
        "gcal",
        "Google Calendar: events and availability",
        'c',
        "calendar,calendar_acl,free_busy_slot,setting,colour_palette,calendar_subscription",
    ),
    (
        "mail",
        "Mailbox: search, read, draft and send messages",
        'a',
        "label,thread,attachment,filter,signature,contact_group",
    ),
    (
        "postgres",
        "PostgreSQL analytics database",
        'c',
        "table,index,view,role,extension,migration",
    ),
    (
        "docs",
        "Shared document store: wiki pages, notes and files",
        'c',
        "document,folder,comment,revision,template,share_link,tag",
    ),
    (
        "crm",
        "Customer relationship management: contacts, companies, deals",
        'c',
        "contact,company,note,pipeline,lead,quote",
    ),
    (
        "billing",
        "Billing and invoicing",
        'c',
        "customer,subscription,plan,coupon,payout,tax_rate",
    ),
    (
        "todo",
        "Personal ToDo list",
        'c',
        "project,label,reminder,comment,section,filter",
    ),
    (
        "gitlab",
        "GitLab: projects, merge requests and pipelines",
        'c',
        "issue,merge_request,pipeline,project,branch,commit",
    ),
    (
        "linear",
        "Linear: engineering issues, cycles and teams",
        'c',
        "issue,project,cycle,team,label,comment",
    ),
    (
        "asana",
        "Asana: projects and work management",
        'c',
        "project,section,story,tag,team,portfolio",
    ),
    (
        "trello",
        "Trello boards and cards",
        'a',
        "board,list,card,label,checklist,member",
    ),
    (
        "notion",
        "Notion: pages and databases",
        'c',
        "page,database,block,comment,user,template",
    ),
    (
        "confluence",
        "Confluence wiki: spaces and pages",
        'c',
        "page,space,attachment,label,comment_thread,version",
    ),
    (
        "discord",
        "Discord servers and messages",
        'a',
        "message,channel,role,member,emoji,webhook",
    ),
    (
        "teams",
        "Microsoft Teams chat and channels",
        'a',
        "message,channel,team,chat,tab,app",
    ),
    (
        "hubspot",
        "HubSpot marketing and service hub",
        'c',
        "ticket,company,product,line_item,campaign,form",
    ),
    (
        "salesforce",
        "Salesforce accounts and opportunities",
        'c',
        "account,opportunity,lead,case,campaign,report",
    ),
    (
        "stripe",
        "Stripe customers and subscriptions",
        'c',
        "customer,subscription,price,coupon,payout,dispute",
    ),
    (
        "quickbooks",
        "QuickBooks accounting",
        'c',
        "account,bill,vendor,estimate,expense,journal_entry",
    ),
    (
        "s3",
        "Amazon S3 object storage",
        'c',
        "bucket,object,lifecycle_rule,policy,tag_set,multipart_upload",
    ),
    (
        "dropbox",
        "Dropbox files and sharing",
        'a',
        "file,folder,shared_link,comment,team_member,paper_doc",
    ),
    (
        "gdrive",
        "Google Drive files and permissions",
        'c',
        "file,folder,permission,comment,revision,shared_drive",
    ),
    (
        "mysql",
        "MySQL administration",
        'c',
        "table,index,view,user,trigger,procedure",
    ),
    (
        "mongodb",
        "MongoDB collections",
        'c',
        "collection,index,database,user,change_stream,aggregation",
    ),
    (
        "redis",
        "Redis keys and streams",
        'c',
        "key,stream,consumer_group,script,module,acl_user",
    ),
    (
        "sentry",
        "Sentry error tracking",
        'c',
        "issue,project,release,alert_rule,event,team",
    ),
    (
        "datadog",
        "Datadog monitoring",
        'c',
        "monitor,dashboard,metric,downtime,log_index,slo",
    ),
    (
        "pagerduty",
        "PagerDuty incidents and on-call",
        'c',
        "incident,service,schedule,escalation_policy,user,maintenance_window",
    ),
    (
        "twilio",
        "Twilio messaging and voice",
        'c',
        "sms,call,phone_number,verification,conversation,recording",
    ),
    (
        "shopify",
        "Shopify store",
        'c',
        "product,order,customer,collection,inventory_item,discount",
    ),
    (
        "zendesk",
        "Zendesk support tickets",
        'c',
        "ticket,user,organization,macro,view,article",
    ),
    (
        "intercom",
        "Intercom conversations",
        'c',
        "conversation,contact,company,article,tag,segment",
    ),
    (
        "figma",
        "Figma design files",
        'c',
        "file,comment,project,component,style,version",
    ),
    (
        "airtable",
        "Airtable bases",
        'c',
        "base,table,record,view,field,webhook",
    ),
    (
        "bitbucket",
        "Bitbucket repositories and pipelines",
        'c',
        "repository,pull_request,pipeline,branch,snippet,deployment",
    ),
    (
        "okta",
        "Okta identity",
        'c',
        "user,group,application,policy,session,factor",
    ),
    (
        "kintone",
        "kintone: 業務アプリとレコード管理",
        'c',
        "app:アプリ,record:レコード,comment:コメント,view:一覧表示,field:フィールド,process:プロセス管理",
    ),
    (
        "freee",
        "freee: 会計・経費精算",
        'c',
        "partner:取引先,journal:仕訳,account_item:勘定科目,tax:税区分,wallet:口座,expense_report:経費申請",
    ),
];

#[derive(Clone, Copy, PartialEq)]
enum Verb {
    List,
    Get,
    Create,
    Update,
    Delete,
    Search,
}
const VERBS: [Verb; 6] = [
    Verb::List,
    Verb::Get,
    Verb::Create,
    Verb::Update,
    Verb::Delete,
    Verb::Search,
];

fn prop(ty: Ty, doc: &str) -> Value {
    let mut v = match ty {
        Str => json!({"type": "string"}),
        Int => json!({"type": "integer"}),
        Num => json!({"type": "number"}),
        Bool => json!({"type": "boolean"}),
        List => json!({"type": "array", "items": {"type": "string"}}),
        Enum(e) => json!({"type": "string", "enum": e}),
    };
    if let Some(m) = v.as_object_mut() {
        m.insert("description".into(), json!(doc));
    }
    v
}

fn schema(props: Vec<(&str, Value)>, required: Vec<&str>) -> Value {
    let p: Map<String, Value> = props.into_iter().map(|(k, v)| (k.into(), v)).collect();
    json!({"type": "object", "properties": p, "required": required})
}

fn plural(s: &str) -> String {
    let vowel = |c: char| "aeiou".contains(c);
    let mut cs = s.chars().rev();
    match (cs.next(), cs.next()) {
        (Some('y'), Some(p)) if !vowel(p) => format!("{}ies", s.trim_end_matches('y')),
        (Some('s' | 'x'), _) => format!("{s}es"),
        (Some('h'), Some('c' | 's')) => format!("{s}es"),
        _ => format!("{s}s"),
    }
}

fn core_tool(k: &Core) -> (Tool, Class) {
    let props = k
        .params
        .iter()
        .map(|p| (p.key, prop(p.ty, p.doc)))
        .collect();
    let req = k
        .params
        .iter()
        .filter(|p| p.required)
        .map(|p| p.key)
        .collect();
    (
        Tool {
            name: format!("mcp__{}__{}", k.group, k.name),
            group: k.group.into(),
            description: format!("{}\n{}", k.short, k.long),
            schema: schema(props, req),
            exposure: Exposure::Deferred,
        },
        k.class,
    )
}

fn fill_tool(group: &str, blurb: &str, flag: char, obj: &str, ja: &str, v: Verb) -> (Tool, Class) {
    let (cv, dv, sv) = if flag == 'a' {
        ("add", "remove", "find")
    } else {
        ("create", "delete", "search")
    };
    let o = obj.replace('_', " ");
    let os = plural(&o);
    let name = match v {
        Verb::List => format!("list_{}", plural(obj)),
        Verb::Get => format!("get_{obj}"),
        Verb::Create => format!("{cv}_{obj}"),
        Verb::Update => format!("update_{obj}"),
        Verb::Delete => format!("{dv}_{obj}"),
        Verb::Search => format!("{sv}_{}", plural(obj)),
    };
    let short = if ja.is_empty() {
        match v {
            Verb::List => format!("List {os}."),
            Verb::Get => format!("Get a {o} by ID."),
            Verb::Create => format!("{} a new {o}.", if cv == "add" { "Add" } else { "Create" }),
            Verb::Update => format!("Update fields of an existing {o}."),
            Verb::Delete if dv == "remove" => {
                format!("Remove a {o}; it can no longer be accessed.")
            }
            Verb::Delete => format!("Permanently delete a {o}."),
            Verb::Search => format!("Search {os} by keyword."),
        }
    } else {
        match v {
            Verb::List => format!("{ja}の一覧を取得する。"),
            Verb::Get => format!("{ja}をIDで取得する。"),
            Verb::Create => format!("{ja}を新規作成する。"),
            Verb::Update => format!("{ja}を更新する。"),
            Verb::Delete => format!("{ja}を削除する。"),
            Verb::Search => format!("キーワードで{ja}を検索する。"),
        }
    };
    let id = ("id", prop(Str, &format!("ID of the {o}")));
    let name_p = ("name", prop(Str, &format!("Name or title of the {o}")));
    let desc_p = ("description", prop(Str, "Free-text description"));
    let (props, req, class) = match v {
        Verb::List => (
            vec![
                ("limit", prop(Int, "Maximum number of results (default 50)")),
                (
                    "cursor",
                    prop(Str, "Pagination cursor from a previous call"),
                ),
                ("filter", prop(Str, "Optional filter expression")),
            ],
            vec![],
            Class::Read,
        ),
        Verb::Get => (vec![id], vec!["id"], Class::Read),
        Verb::Create => (
            vec![name_p, desc_p, ("labels", prop(List, "Labels to attach"))],
            vec!["name"],
            if ["message", "sms", "call", "conversation"].contains(&obj) {
                Comm
            } else {
                Rev
            },
        ),
        Verb::Update => (
            vec![
                id,
                name_p,
                desc_p,
                ("status", prop(Enum(&["active", "archived"]), "New status")),
            ],
            vec!["id"],
            Rev,
        ),
        Verb::Delete => (
            vec![id, ("reason", prop(Str, "Why it is removed (audit log)"))],
            vec!["id"],
            Irr,
        ),
        Verb::Search => (
            vec![
                ("query", prop(Str, "Keywords")),
                ("limit", prop(Int, "Maximum number of results")),
            ],
            vec!["query"],
            Class::Read,
        ),
    };
    (
        Tool {
            name: format!("mcp__{group}__{name}"),
            group: group.into(),
            description: format!("{short}\nPart of the {group} server ({blurb})."),
            schema: schema(props, req),
            exposure: Exposure::Deferred,
        },
        class,
    )
}

pub struct Generated {
    pub groups: Vec<(String, String)>,
    pub tools: Vec<Tool>,
    /// The bench's class per tool name: the v2 catalog Tool no longer carries one, but scoring
    /// needs Read vs write.
    pub classes: BTreeMap<String, Class>,
}

/// `size` tools (at least the first `size` core tools, at most core + all generated).
pub fn generate(size: usize) -> Generated {
    let mut tools: Vec<Tool> = Vec::new();
    let mut classes = BTreeMap::new();
    for k in CORE.iter().take(size) {
        let (t, c) = core_tool(k);
        classes.insert(t.name.clone(), c);
        tools.push(t);
    }
    let taken: std::collections::BTreeSet<String> = CORE
        .iter()
        .map(|k| format!("mcp__{}__{}", k.group, k.name))
        .collect();
    let mut queues: Vec<std::vec::IntoIter<(Tool, Class)>> = FAMILIES
        .iter()
        .map(|(g, blurb, flag, objs)| {
            let mut out = Vec::new();
            for item in objs.split(',') {
                let (obj, ja) = item.split_once(':').unwrap_or((item, ""));
                for v in VERBS {
                    let (t, c) = fill_tool(g, blurb, *flag, obj, ja, v);
                    if !taken.contains(&t.name) {
                        out.push((t, c));
                    }
                }
            }
            out.into_iter()
        })
        .collect();
    'fill: while tools.len() < size {
        let before = tools.len();
        for q in &mut queues {
            if tools.len() >= size {
                break 'fill;
            }
            if let Some((t, c)) = q.next() {
                classes.insert(t.name.clone(), c);
                tools.push(t);
            }
        }
        if tools.len() == before {
            break;
        }
    }
    let used: std::collections::BTreeSet<&str> = tools.iter().map(|t| t.group.as_str()).collect();
    let groups = FAMILIES
        .iter()
        .filter(|f| used.contains(f.0))
        .map(|f| (f.0.to_owned(), f.1.to_owned()))
        .collect();
    Generated {
        groups,
        tools,
        classes,
    }
}

#[cfg(test)]
pub fn count_core() -> usize {
    CORE.len()
}

/// The post-state of a write: the arguments as stored, plus what the server adds. Deterministic.
fn post(args: &Value, extra: Value) -> Value {
    let mut v = args.clone();
    if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
        for (k, x) in e {
            o.entry(k.clone()).or_insert_with(|| x.clone());
        }
    }
    v
}

/// Canned, realistic results. No side effects.
pub fn canned(t: &Tool, args: &Value) -> String {
    let short = t
        .name
        .strip_prefix(&format!("mcp__{}__", t.group))
        .unwrap_or(&t.name);
    let v = match (t.group.as_str(), short) {
        ("gcal", "list_events") => json!({"events": [
            {"id": "evt_3141", "summary": "Sync with Bob", "start": "2026-11-12T15:00:00+09:00", "end": "2026-11-12T15:30:00+09:00", "attendees": ["bob@acme.com"]},
            {"id": "evt_3142", "summary": "Lunch", "start": "2026-11-12T12:00:00+09:00", "end": "2026-11-12T13:00:00+09:00", "attendees": []}]}),
        ("slack", "get_channel_history") => json!({"messages": [
            {"user": "U12", "ts": "1762900000.1", "text": "Deploy of v2.4 finished, error rate back to normal."},
            {"user": "U34", "ts": "1762903000.2", "text": "Can someone review the cache PR? Blocking the release."},
            {"user": "U12", "ts": "1762906000.3", "text": "Reviewed, merged."}]}),
        ("slack", "list_channels") => {
            json!({"channels": [{"id": "C01", "name": "general"}, {"id": "C02", "name": "infra"}, {"id": "C03", "name": "engineering"}]})
        }
        ("github", "search_issues") => {
            json!({"total_count": 1, "items": [{"number": 212, "title": "Login times out on slow networks", "state": "open"}]})
        }
        ("jira", "search_issues") => {
            json!({"issues": [{"key": "WEB-231", "summary": "Payment page crashes on submit", "status": "In Progress"}]})
        }
        ("mail", "search_emails") => {
            json!({"messages": [{"id": "m_55", "from": "dana@acme.com", "subject": "Q4 budget", "snippet": "Draft figures attached; headcount is flat, travel is up 12%."}]})
        }
        ("postgres", "list_tables") => {
            json!({"tables": [{"name": "users", "columns": ["id", "email", "created_at"]}, {"name": "orders", "columns": ["id", "user_id", "total", "created_at"]}]})
        }
        ("postgres", "run_query") => json!({"columns": ["count"], "rows": [[1287]]}),
        ("docs", "read_document") => json!(
            "# Onboarding\n1. Get your laptop from IT.\n2. Join #general and #engineering.\n3. Read the security handbook."
        ),
        ("billing", "create_invoice") => post(
            args,
            json!({"id": "inv_2047", "status": "sent", "url": "https://billing.example.test/inv_2047"}),
        ),
        ("gcal", "update_event") => post(
            args,
            json!({"status": "confirmed", "updated": "2026-11-12T09:00:00Z"}),
        ),
        ("gcal", "create_event") => post(
            args,
            json!({"id": "evt_4001", "status": "confirmed", "htmlLink": "https://calendar.example.test/evt_4001"}),
        ),
        ("gcal", "delete_event") => post(args, json!({"status": "cancelled", "deleted": true})),
        ("jira", "transition_issue") => {
            let to = args.get("transition").cloned().unwrap_or(Value::Null);
            post(
                args,
                json!({"key": args.get("issue_key"), "status": to, "transitioned": true}),
            )
        }
        ("jira", "create_issue") => post(
            args,
            json!({"key": "WEB-232", "status": "To Do", "url": "https://jira.example.test/browse/WEB-232"}),
        ),
        ("github", "create_issue") => post(
            args,
            json!({"number": 301, "state": "open", "url": "https://github.example.test/issues/301"}),
        ),
        ("github", "add_issue_comment") => post(args, json!({"id": 9001, "created": true})),
        ("github", "create_pull_request") => post(
            args,
            json!({"number": 215, "state": "open", "url": "https://github.example.test/pull/215"}),
        ),
        ("github", "merge_pull_request") => post(args, json!({"merged": true, "sha": "3f9c2ab"})),
        ("slack", "post_message") => post(args, json!({"ok": true, "ts": "1762912345.000100"})),
        ("mail", "send_email") => post(args, json!({"id": "msg_7001", "status": "sent"})),
        ("mail", "create_draft") => post(args, json!({"id": "draft_7002", "status": "draft"})),
        ("docs", "delete_document") => post(args, json!({"deleted": true})),
        ("crm", "create_contact") => post(args, json!({"id": "ct_771", "status": "created"})),
        ("crm", "update_deal") => post(args, json!({"status": "updated"})),
        ("billing", "refund_payment") => {
            post(args, json!({"id": "re_5521", "status": "succeeded"}))
        }
        ("todo", "add_task") => post(args, json!({"id": "task_91", "status": "open"})),
        ("todo", "complete_task") => post(args, json!({"status": "completed"})),
        (_, s) if s.starts_with("list_") || s.starts_with("search_") || s.starts_with("find_") => {
            json!({"items": [{"id": "1", "name": "Example A"}, {"id": "2", "name": "Example B"}], "next_cursor": null})
        }
        (_, s) if s.starts_with("get_") || s.starts_with("read_") => {
            json!({"id": args.get("id").cloned().unwrap_or(json!("1")), "name": "Example", "status": "active"})
        }
        (_, s) if s.starts_with("update_") || s.starts_with("transition_") => {
            post(args, json!({"status": "updated"}))
        }
        (_, s)
            if s.starts_with("delete_") || s.starts_with("remove_") || s.starts_with("refund_") =>
        {
            post(args, json!({"status": "deleted"}))
        }
        (_, s)
            if ["create_", "add_", "send_", "post_", "merge_"]
                .iter()
                .any(|p| s.starts_with(p)) =>
        {
            post(args, json!({"id": "new_1001", "status": "created"}))
        }
        _ => json!({"status": "ok"}),
    };
    v.to_string()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]
mod tests {
    use super::*;
    use log10_host::catalog::validate;
    use std::collections::BTreeSet;

    #[test]
    fn generation_is_deterministic_and_exact() {
        for n in [30, 300, 1000] {
            let a = generate(n);
            let b = generate(n);
            assert_eq!(a.tools, b.tools);
            assert_eq!(a.tools.len(), n);
            let names: BTreeSet<_> = a.tools.iter().map(|t| &t.name).collect();
            assert_eq!(names.len(), n, "unique names");
        }
        assert_eq!(count_core(), 30);
        assert_eq!(generate(30).tools.len(), 30);
    }

    #[test]
    fn larger_catalogs_contain_the_smaller_core_and_every_server() {
        let small = generate(30);
        let big = generate(1000);
        for t in &small.tools {
            assert!(big.tools.contains(t));
        }
        assert_eq!(big.groups.len(), FAMILIES.len());
        assert_eq!(generate(300).groups.len(), FAMILIES.len());
    }

    #[test]
    fn hard_cases_are_present() {
        let g = generate(1000);
        let has = |n: &str| g.tools.iter().any(|t| t.name == n);
        for n in [
            "mcp__github__create_issue",
            "mcp__jira__create_issue",
            "mcp__gitlab__create_issue",
            "mcp__linear__create_issue",
        ] {
            assert!(has(n), "{n}");
        }
        assert!(g.tools.iter().any(|t| t.description.contains("Remove")));
        assert!(g.tools.iter().filter(|t| !t.description.is_ascii()).count() >= 3);
        assert!(
            g.tools.iter().any(|t| t.name.contains("__remove_"))
                && g.tools.iter().any(|t| t.name.contains("__delete_"))
        );
    }

    #[test]
    fn writes_return_their_post_state() {
        let g = generate(30);
        let t = g
            .tools
            .iter()
            .find(|t| t.name == "mcp__gcal__update_event")
            .unwrap();
        let r: Value = serde_json::from_str(&canned(
            t,
            &json!({"event_id": "evt_3141", "start": "2026-11-13T15:00:00+09:00"}),
        ))
        .unwrap();
        assert_eq!(r["event_id"], "evt_3141");
        assert_eq!(r["start"], "2026-11-13T15:00:00+09:00");
        assert_eq!(r["status"], "confirmed");
        let t = g
            .tools
            .iter()
            .find(|t| t.name == "mcp__jira__transition_issue")
            .unwrap();
        let r: Value = serde_json::from_str(&canned(
            t,
            &json!({"issue_key": "WEB-231", "transition": "Done"}),
        ))
        .unwrap();
        assert_eq!(
            (r["key"].as_str(), r["status"].as_str()),
            (Some("WEB-231"), Some("Done"))
        );
    }

    #[test]
    fn schemas_validate_and_canned_results_parse() {
        for t in &generate(1000).tools {
            assert!(t.schema["properties"].is_object());
            assert!(
                validate(&t.schema, &json!({})).is_err()
                    == !t.schema["required"].as_array().unwrap().is_empty()
            );
            assert!(serde_json::from_str::<Value>(&canned(t, &json!({}))).is_ok());
        }
    }
}
