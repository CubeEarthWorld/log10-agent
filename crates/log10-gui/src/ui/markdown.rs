//! Markdown produces only fixed presentation nodes; source HTML and URLs never become markup.
use dioxus::prelude::*;
use pulldown_cmark::{Alignment, Event, HeadingLevel, LinkType, Options, Parser, Tag};
use std::rc::Rc;

#[component]
pub(crate) fn Markdown(text: Rc<String>) -> Element {
    rsx! {div{class:"markdown selectable",{document(&text)}}}
}

fn document(text: &str) -> Element {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut roots = Vec::new();
    let mut stack: Vec<(Tag<'_>, Vec<Element>)> = Vec::new();
    for event in Parser::new_ext(text, options) {
        let node = match event {
            Event::Start(tag) => {
                // Fall back to literal text before untrusted nesting can grow a deep DOM.
                if stack.len() == 64 {
                    return rsx! {pre{"{text}"}};
                }
                stack.push((tag, Vec::new()));
                continue;
            }
            Event::End(_) => {
                let (tag, children) = stack.pop().expect("balanced Markdown events");
                let header = stack
                    .last()
                    .is_some_and(|(tag, _)| matches!(tag, Tag::TableHead));
                let column = stack.last().map_or(0, |(_, children)| children.len());
                let alignment = stack.iter().rev().find_map(|(tag, _)| match tag {
                    Tag::Table(columns) => columns.get(column),
                    _ => None,
                });
                block(
                    tag,
                    children,
                    header,
                    alignment.copied().unwrap_or(Alignment::None),
                )
            }
            Event::Text(value)
            | Event::Html(value)
            | Event::InlineHtml(value)
            | Event::InlineMath(value)
            | Event::DisplayMath(value)
            | Event::FootnoteReference(value) => rsx! {"{value}"},
            Event::Code(value) => rsx! {code{"{value}"}},
            Event::SoftBreak | Event::HardBreak => rsx! {br{}},
            Event::Rule => rsx! {hr{}},
            Event::TaskListMarker(done) => {
                rsx! {span{class:"markdown-check",{if done{"☑ "}else{"☐ "}}}}
            }
        };
        if let Some((_, children)) = stack.last_mut() {
            children.push(node);
        } else {
            roots.push(node);
        }
    }
    rsx! {for node in roots{{node}}}
}

fn block(tag: Tag<'_>, children: Vec<Element>, header: bool, alignment: Alignment) -> Element {
    let align = match alignment {
        Alignment::Left => "left",
        Alignment::Center => "center",
        Alignment::Right => "right",
        Alignment::None => "start",
    };
    let children = rsx! {for child in children{{child}}};
    match tag {
        Tag::Paragraph => rsx! {p{{children}}},
        Tag::Heading { level, .. } => match level {
            HeadingLevel::H1 => rsx! {h1{{children}}},
            HeadingLevel::H2 => rsx! {h2{{children}}},
            HeadingLevel::H3 => rsx! {h3{{children}}},
            HeadingLevel::H4 => rsx! {h4{{children}}},
            HeadingLevel::H5 => rsx! {h5{{children}}},
            HeadingLevel::H6 => rsx! {h6{{children}}},
        },
        Tag::BlockQuote(_) => rsx! {blockquote{{children}}},
        Tag::CodeBlock(_) => rsx! {pre{code{{children}}}},
        Tag::HtmlBlock => rsx! {pre{{children}}},
        Tag::List(Some(start)) => rsx! {ol{start:"{start}",{children}}},
        Tag::List(None) => rsx! {ul{{children}}},
        Tag::Item => rsx! {li{{children}}},
        Tag::Emphasis => rsx! {em{{children}}},
        Tag::Strong => rsx! {strong{{children}}},
        Tag::Strikethrough => rsx! {del{{children}}},
        Tag::Table(_) => rsx! {div{class:"markdown-table",table{{children}}}},
        Tag::TableHead => rsx! {thead{tr{{children}}}},
        Tag::TableRow => rsx! {tr{{children}}},
        Tag::TableCell if header => rsx! {th{scope:"col",text_align:align,{children}}},
        Tag::TableCell => rsx! {td{text_align:align,{children}}},
        Tag::Link {
            link_type: LinkType::Autolink | LinkType::Email,
            ..
        } => children,
        Tag::Link { dest_url, .. } => rsx! {span{{children}" ({dest_url})"}},
        Tag::Image { .. } => rsx! {span{class:"markdown-image","["{children}"]"}},
        _ => children,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::icon::testing::render;
    #[test]
    fn commonmark_and_chat_extensions_are_presentation_nodes() {
        fn fixture() -> Element {
            document(
                "# 見出し\n\n**太字** *斜体* ~~取消~~ `x < y`\n\n- [x] 済\n- [ ] 次\n\n3. 三\n4. 四\n\n> 引用\n\n---\n\n| 名称 | 数 |\n| :--- | ---: |\n| 珈琲 | 2 |\n\n```rust\nlet x = \"<img>\";\n```\n",
            )
        }
        let html = render(fixture);
        for expected in [
            "<h1>見出し</h1>",
            "<strong>太字</strong>",
            "<em>斜体</em>",
            "<del>取消</del>",
            "<code>x &lt; y</code>",
            "☑ ",
            "☐ ",
            "<ol start=\"3\">",
            "<blockquote>",
            "<hr>",
            "<thead><tr><th scope=\"col\" style=\"text-align:left;\">",
            "text-align:right;",
            "<pre><code>let x = &quot;&lt;img&gt;&quot;;",
        ] {
            assert!(html.contains(expected), "missing {expected}: {html}");
        }
    }
    #[test]
    fn source_markup_and_urls_cannot_load_resources_or_create_controls() {
        fn fixture() -> Element {
            document(
                "<script>alert(1)</script>\n\n<img src=x onerror=alert(2)>\n\n<a data-control=send href='javascript:evil()'>fake</a>\n\n[link](javascript:evil) ![alt](https://example.com/image.png) <https://example.com>\n\n&amp;lt;button&amp;gt;",
            )
        }
        let html = render(fixture);
        for forbidden in ["<script", "<img", "<a ", "<button", "<iframe"] {
            assert!(!html.contains(forbidden), "{html}");
        }
        for tag in html
            .split('<')
            .skip(1)
            .filter_map(|part| part.split_once('>').map(|(tag, _)| tag))
        {
            for forbidden in [
                " href=",
                " src=",
                " data-control=",
                " onclick=",
                " onerror=",
            ] {
                assert!(!tag.contains(forbidden), "{html}");
            }
        }
        assert!(
            html.contains("&lt;script&gt;")
                && html.contains("[alt]")
                && html.contains("https://example.com")
                && html.contains("javascript:evil"),
            "{html}"
        );
    }
    #[test]
    fn incomplete_pages_and_deep_nesting_stay_readable() {
        fn incomplete() -> Element {
            document("## 途中\n\n```rs\nx < 2")
        }
        assert!(render(incomplete).contains("<pre><code>x &lt; 2</code></pre>"));
        fn deep() -> Element {
            document(&format!("{}本文", "> ".repeat(100)))
        }
        let html = render(deep);
        assert!(html.starts_with("<pre>") && html.contains("本文"), "{html}");
    }
}
