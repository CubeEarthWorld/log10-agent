//! One stroke icon set (currentColor, 1.6 px; design §8). Decorative: the owning control carries
//! the accessible name, so the svg is `aria-hidden`.
use super::IconName;
use dioxus::prelude::*;

/// The svg path data of an icon on a 24 px grid.
pub(crate) fn shape(name: IconName) -> &'static str {
    match name {
        IconName::Close => "M6 6l12 12M18 6L6 18",
        IconName::Send => "M4 12l16-8-6 16-3-7-7-1z",
        IconName::Stop => "M7 7h10v10H7z",
        IconName::Steer => "M5 12h11M12 6l6 6-6 6",
        IconName::Settings => {
            "M12 9a3 3 0 100 6 3 3 0 000-6zM4 12h2M18 12h2M12 4v2M12 18v2M6.3 6.3l1.4 1.4M16.3 16.3l1.4 1.4M6.3 17.7l1.4-1.4M16.3 7.7l1.4-1.4"
        }
        IconName::Folder => "M3 7a2 2 0 012-2h4l2 2h8a2 2 0 012 2v8a2 2 0 01-2 2H5a2 2 0 01-2-2z",
        IconName::Plus => "M12 5v14M5 12h14",
        IconName::Menu => "M5 7h14M5 12h14M5 17h14",
        IconName::Fit => "M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5",
        IconName::ZoomIn => {
            "M10.5 4a6.5 6.5 0 100 13 6.5 6.5 0 000-13zM15.5 15.5L20 20M8 10.5h5M10.5 8v5"
        }
        IconName::ZoomOut => "M10.5 4a6.5 6.5 0 100 13 6.5 6.5 0 000-13zM15.5 15.5L20 20M8 10.5h5",
        IconName::Eye => {
            "M2 12s3.5-6 10-6 10 6 10 6-3.5 6-10 6S2 12 2 12zM12 9a3 3 0 100 6 3 3 0 000-6z"
        }
        IconName::Check => "M5 12.5l4.5 4.5L19 7",
        IconName::Question => {
            "M12 3a9 9 0 100 18 9 9 0 000-18zM9.5 9.5a2.5 2.5 0 115 0c0 1.5-2.5 2-2.5 3.5M12 17h.01"
        }
        IconName::Pencil => "M4 20l1-4L16 5l3 3L8 19zM14 7l3 3",
        IconName::Archive => "M4 5h16v4H4zM5 9v10h14V9M10 13h4",
        IconName::Restore => "M4 12a8 8 0 108-8M4 4v5h5",
        IconName::Trash => "M5 7h14M10 7V4h4v3M7 7l1 13h8l1-13M10 11v6M14 11v6",
        IconName::More => "M6 12h.01M12 12h.01M18 12h.01",
        IconName::Lock => "M7 11V7a5 5 0 0110 0v4M5 11h14v10H5zM12 15v3",
        IconName::Slash => "M15.5 4L8.5 20",
    }
}

#[component]
pub(crate) fn Icon(name: IconName) -> Element {
    rsx! {svg{class:"icon","viewBox":"0 0 24 24","aria-hidden":"true",path{d:shape(name)}}}
}

/// Test support shared by every component test of this directory: render a root component to a
/// flat markup string (static and dynamic attributes, text; listeners and `None` values omitted,
/// `Bool(false)` kept as `name=false` so a stray false attribute fails a test).
#[cfg(test)]
pub(crate) mod testing {
    use crate::app::dispatch::Queue;
    use dioxus::{
        dioxus_core::{AttributeValue, DynamicNode, TemplateAttribute, TemplateNode, VNode},
        prelude::*,
    };

    pub(crate) fn render(app: fn() -> Element) -> String {
        let mut dom = VirtualDom::new(app).with_root_context(Queue::default());
        dom.rebuild_in_place();
        let mut out = String::new();
        vnode(&dom, dom.base_scope().root_node(), &mut out);
        out
    }
    fn vnode(dom: &VirtualDom, node: &VNode, out: &mut String) {
        for root in node.template.roots {
            template(dom, node, root, out);
        }
    }
    fn template(dom: &VirtualDom, node: &VNode, t: &TemplateNode, out: &mut String) {
        match t {
            TemplateNode::Element {
                tag,
                attrs,
                children,
                ..
            } => {
                out.push('<');
                out.push_str(tag);
                let mut styles = String::new();
                for attr in *attrs {
                    match attr {
                        TemplateAttribute::Static {
                            name,
                            value,
                            namespace,
                        } => attribute(out, &mut styles, name, value, *namespace),
                        TemplateAttribute::Dynamic { id } => {
                            for a in node.dynamic_attrs[*id].iter() {
                                match &a.value {
                                    AttributeValue::Text(s) => {
                                        attribute(out, &mut styles, a.name, s, a.namespace)
                                    }
                                    AttributeValue::Bool(b) => {
                                        out.push_str(&format!(" {}={b}", a.name))
                                    }
                                    AttributeValue::Int(n) => attribute(
                                        out,
                                        &mut styles,
                                        a.name,
                                        &n.to_string(),
                                        a.namespace,
                                    ),
                                    AttributeValue::Float(n) => attribute(
                                        out,
                                        &mut styles,
                                        a.name,
                                        &n.to_string(),
                                        a.namespace,
                                    ),
                                    _ => {}
                                }
                            }
                        }
                    }
                }
                if !styles.is_empty() {
                    out.push_str(&format!(" style=\"{}\"", escape(&styles)));
                }
                out.push('>');
                for child in *children {
                    template(dom, node, child, out);
                }
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
            TemplateNode::Text { text } => out.push_str(&escape(text)),
            TemplateNode::Dynamic { id } => match &node.dynamic_nodes[*id] {
                DynamicNode::Text(text) => out.push_str(&escape(&text.value)),
                DynamicNode::Fragment(list) => {
                    for item in list {
                        vnode(dom, item, out);
                    }
                }
                DynamicNode::Component(component) => {
                    if let Some(scope) = component.mounted_scope(*id, node, dom) {
                        vnode(dom, scope.root_node(), out);
                    }
                }
                _ => {}
            },
        }
    }
    fn escape(text: &str) -> String {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    }
    fn attribute(
        out: &mut String,
        styles: &mut String,
        name: &str,
        value: &str,
        namespace: Option<&str>,
    ) {
        if namespace == Some("style") {
            styles.push_str(&format!("{name}:{value};"));
        } else {
            out.push_str(&format!(" {name}=\"{}\"", escape(value)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::render;
    use super::*;
    fn app() -> Element {
        rsx! {Icon{name:IconName::Close}}
    }
    #[test]
    fn preview_preserves_style_namespace_and_escapes_markup() {
        fn fixture() -> Element {
            rsx! {div{width:"40px",left:"12px",title:"a\"<&","<text>"}}
        }
        let html = render(fixture);
        assert!(html.contains("style=\"width:40px;left:12px;\""), "{html}");
        assert!(
            html.contains("title=\"a&quot;&lt;&amp;\"") && html.contains("&lt;text&gt;"),
            "{html}"
        );
        assert!(!html.contains(" width="));
    }
    #[test]
    fn icon_is_decorative_and_every_name_has_a_shape() {
        let html = render(app);
        assert!(
            html.contains("aria-hidden=\"true\"")
                && html.contains("class=\"icon\"")
                && html.contains("d=\"M6 6l12 12"),
            "{html}"
        );
        for name in [
            IconName::Close,
            IconName::Send,
            IconName::Stop,
            IconName::Steer,
            IconName::Settings,
            IconName::Folder,
            IconName::Plus,
            IconName::Menu,
            IconName::Fit,
            IconName::ZoomIn,
            IconName::ZoomOut,
            IconName::Eye,
            IconName::Check,
            IconName::Question,
            IconName::Pencil,
            IconName::Archive,
            IconName::Restore,
            IconName::Trash,
            IconName::More,
            IconName::Slash,
            IconName::Lock,
        ] {
            assert!(shape(name).starts_with('M'), "{name:?}");
        }
    }
}
