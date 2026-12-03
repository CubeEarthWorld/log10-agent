//! Artifacts in a conversation (extensions.md §6.6): files the model wrote with `write` or `edit`
//! under `.log10/artifacts/`. The shell decides what may run; this only finds them.
use crate::log::CallView;

/// The artifact paths a response wrote, once each, in order.
pub(crate) fn written(calls: &[CallView]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in calls
        .iter()
        .filter(|c| matches!(c.tool.as_str(), "write" | "edit"))
    {
        if let Some(p) = path_of(&c.args)
            && !out.contains(&p)
        {
            out.push(p);
        }
    }
    out
}

/// The call's `path`, if it is an artifact (relative to the workspace, or absolute).
fn path_of(args: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(args).ok()?;
    let p = v.get("path")?.as_str()?;
    let n = p.replace('\\', "/");
    let inside = n
        .strip_prefix(".log10/artifacts/")
        .or_else(|| n.split_once("/.log10/artifacts/").map(|(_, rest)| rest));
    inside
        .filter(|rest| !rest.is_empty() && !rest.ends_with('/'))
        .map(|_| p.to_owned())
}

/// The file name shown for an artifact.
pub(crate) fn name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use log10_proto::CallId;

    fn call(tool: &str, path: &str) -> CallView {
        CallView {
            id: CallId(format!("{tool}{path}")),
            tool: tool.into(),
            what: path.into(),
            args: serde_json::json!({ "path": path, "content": "x" }).to_string(),
            status: None,
        }
    }

    #[test]
    fn only_writes_into_the_artifacts_folder_count_once_each() {
        let calls = [
            call("write", ".log10/artifacts/chart.jsx"),
            call("edit", ".log10/artifacts/chart.jsx"),
            call("write", r"C:\w\.log10\artifacts\page.html"),
            call("read", ".log10/artifacts/other.md"),
            call("write", "src/.log10/artifactsx/no.html"),
            call("write", "notes.md"),
            call("write", ".log10/artifacts/"),
        ];
        assert_eq!(
            written(&calls),
            [
                ".log10/artifacts/chart.jsx",
                r"C:\w\.log10\artifacts\page.html"
            ]
        );
        assert_eq!(name(r"C:\w\.log10\artifacts\page.html"), "page.html");
    }
}
