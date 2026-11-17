//! Markdown as a fixed node tree (ui.md §5): the text is parsed into these nodes first and only
//! they are drawn. Source HTML becomes text; a link becomes a node that opens the default browser
//! after the person confirms; images become their alt text.
use pulldown_cmark::{Alignment, Event, HeadingLevel, Options, Parser, Tag};

/// Deeper untrusted nesting is shown as plain text instead.
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Align {
    Start,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Kind {
    P,
    H(u8),
    Quote,
    Pre,
    Ol(u64),
    Ul,
    Li,
    Em,
    Strong,
    Del,
    Table,
    Head,
    Row,
    Cell {
        header: bool,
        align: Align,
    },
    /// A container with no element of its own (footnotes, definitions, metadata, image alt text).
    Plain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Node {
    El(Kind, Vec<Node>),
    Text(String),
    Code(String),
    Break,
    Rule,
    Check(bool),
    Link { url: String, kids: Vec<Node> },
}

fn kind(tag: &Tag<'_>, header: bool, align: Option<Alignment>) -> Kind {
    match tag {
        Tag::Paragraph => Kind::P,
        Tag::Heading { level, .. } => Kind::H(match level {
            HeadingLevel::H1 => 1,
            HeadingLevel::H2 => 2,
            HeadingLevel::H3 => 3,
            HeadingLevel::H4 => 4,
            HeadingLevel::H5 => 5,
            HeadingLevel::H6 => 6,
        }),
        Tag::BlockQuote(_) => Kind::Quote,
        Tag::CodeBlock(_) | Tag::HtmlBlock => Kind::Pre,
        Tag::List(Some(n)) => Kind::Ol(*n),
        Tag::List(None) => Kind::Ul,
        Tag::Item => Kind::Li,
        Tag::Emphasis => Kind::Em,
        Tag::Strong => Kind::Strong,
        Tag::Strikethrough => Kind::Del,
        Tag::Table(_) => Kind::Table,
        Tag::TableHead => Kind::Head,
        Tag::TableRow => Kind::Row,
        Tag::TableCell => Kind::Cell {
            header,
            align: match align {
                Some(Alignment::Left) => Align::Left,
                Some(Alignment::Center) => Align::Center,
                Some(Alignment::Right) => Align::Right,
                _ => Align::Start,
            },
        },
        _ => Kind::Plain,
    }
}

/// The node tree of `text`.
pub(crate) fn parse(text: &str) -> Vec<Node> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut roots = Vec::new();
    // Open tags with their children; table column alignments ride along.
    let mut stack: Vec<(Tag<'_>, Vec<Node>)> = Vec::new();
    for event in Parser::new_ext(text, options) {
        let node = match event {
            Event::Start(tag) => {
                if stack.len() >= MAX_DEPTH {
                    return vec![Node::El(Kind::Pre, vec![Node::Text(text.to_owned())])];
                }
                stack.push((tag, Vec::new()));
                continue;
            }
            Event::End(_) => {
                let Some((tag, kids)) = stack.pop() else {
                    continue;
                };
                let header = stack.iter().any(|(t, _)| matches!(t, Tag::TableHead));
                let column = stack.last().map_or(0, |(_, k)| k.len());
                let align = stack.iter().rev().find_map(|(t, _)| match t {
                    Tag::Table(cols) => cols.get(column).copied(),
                    _ => None,
                });
                match tag {
                    Tag::Link { dest_url, .. } => Node::Link {
                        url: dest_url.into_string(),
                        kids,
                    },
                    Tag::Image { .. } => {
                        let mut alt = vec![Node::Text("[".into())];
                        alt.extend(kids);
                        alt.push(Node::Text("]".into()));
                        Node::El(Kind::Plain, alt)
                    }
                    t => Node::El(kind(&t, header, align), kids),
                }
            }
            Event::Text(v)
            | Event::Html(v)
            | Event::InlineHtml(v)
            | Event::InlineMath(v)
            | Event::DisplayMath(v)
            | Event::FootnoteReference(v) => Node::Text(v.into_string()),
            Event::Code(v) => Node::Code(v.into_string()),
            Event::SoftBreak | Event::HardBreak => Node::Break,
            Event::Rule => Node::Rule,
            Event::TaskListMarker(done) => Node::Check(done),
        };
        match stack.last_mut() {
            Some((_, kids)) => kids.push(node),
            None => roots.push(node),
        }
    }
    // An unfinished message (still streaming) closes what is open.
    while let Some((tag, kids)) = stack.pop() {
        let node = Node::El(kind(&tag, false, None), kids);
        match stack.last_mut() {
            Some((_, k)) => k.push(node),
            None => roots.push(node),
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(nodes: &[Node]) -> String {
        nodes
            .iter()
            .map(|n| match n {
                Node::Text(t) | Node::Code(t) => t.clone(),
                Node::El(_, k) | Node::Link { kids: k, .. } => text(k),
                _ => String::new(),
            })
            .collect()
    }

    #[test]
    fn blocks_and_inlines_become_fixed_nodes() {
        let n = parse(
            "# 見出し\n\n**太字** `x < y`\n\n- [x] 済\n\n3. 三\n\n| a | b |\n| :- | -: |\n| 1 | 2 |\n",
        );
        assert!(matches!(n.first(), Some(Node::El(Kind::H(1), _))));
        assert!(
            matches!(&n[1], Node::El(Kind::P, k) if matches!(&k[0], Node::El(Kind::Strong, _)))
        );
        let Node::El(Kind::Table, rows) = &n[4] else {
            panic!("table: {n:?}")
        };
        let Node::El(Kind::Head, head) = &rows[0] else {
            panic!("head")
        };
        assert!(matches!(
            &head[1],
            Node::El(
                Kind::Cell {
                    header: true,
                    align: Align::Right
                },
                _
            )
        ));
        assert!(text(&n).contains("x < y"));
    }

    #[test]
    fn html_and_links_never_become_markup() {
        let n = parse("<script>alert(1)</script>\n\n[a](javascript:x) ![alt](https://e/i.png)");
        assert_eq!(
            n[0],
            Node::El(
                Kind::Pre,
                vec![Node::Text("<script>alert(1)</script>\n".into())]
            )
        );
        let Node::El(Kind::P, k) = &n[1] else {
            panic!("{n:?}")
        };
        assert!(matches!(&k[0], Node::Link { url, .. } if url == "javascript:x"));
        assert!(text(k).contains("[alt]"));
    }

    #[test]
    fn deep_nesting_and_open_blocks_stay_readable() {
        let deep = parse(&format!("{}本文", "> ".repeat(100)));
        assert!(matches!(&deep[..], [Node::El(Kind::Pre, _)]));
        let open = parse("```rs\nx < 2");
        assert!(text(&open).contains("x < 2"));
    }
}
