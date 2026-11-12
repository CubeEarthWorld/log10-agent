//! What a running turn is doing, in the few words a person reads (shared by the TUI and the GUI status line).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Sending,
    Thinking,
    Writing,
    Reading,
    Editing,
    Running,
    Searching,
    Delegating,
    Waiting,
}

impl Phase {
    /// The tool names of the Host, grouped into the few verbs a person reads.
    pub fn of_tool(name: &str) -> Self {
        let name = name.to_ascii_lowercase();
        let is = |prefixes: &[&str]| prefixes.iter().any(|p| name.starts_with(p));
        if is(&["read", "grep", "glob", "ls", "view"]) {
            Self::Reading
        } else if is(&["edit", "write", "patch", "apply"]) {
            Self::Editing
        } else if is(&["web", "search", "fetch"]) {
            Self::Searching
        } else if is(&["session.", "agent", "builder"]) {
            Self::Delegating
        } else {
            Self::Running
        }
    }
    /// The status word.
    pub fn word(self, ja: bool) -> &'static str {
        let (ja_word, en) = match self {
            Self::Sending => ("送信中…", "Sending…"),
            Self::Thinking => ("考え中…", "Thinking…"),
            Self::Writing => ("書き込み中…", "Writing…"),
            Self::Reading => ("読み取り中…", "Reading…"),
            Self::Editing => ("編集中…", "Editing…"),
            Self::Running => ("実行中…", "Running…"),
            Self::Searching => ("調べ中…", "Searching…"),
            Self::Delegating => ("委任中…", "Delegating…"),
            Self::Waiting => ("承認待ち", "Waiting for approval"),
        };
        if ja { ja_word } else { en }
    }
}
