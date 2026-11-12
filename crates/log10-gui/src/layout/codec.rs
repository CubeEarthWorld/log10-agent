//! String-id persistence (design §5, R2): contribution ids are text, never registry positions.
//! Unknown ids, unknown fields, over-deep or over-large trees are errors, checked while decoding so
//! a hostile file cannot make the decoder recurse or allocate beyond the limits.
use super::tree::{MAX_DEPTH, MAX_PANES, MAX_VIEWS, split};
use super::*;
use crate::contrib::ViewDecl;
use serde_json::{Map, Value, json};

fn node(n: &Node) -> Value {
    match n {
        Node::Pane(p) => {
            json!({"tabs":p.tabs.iter().map(|t|match &t.key{Some(k)=>json!({"view":t.contrib.0,"key":&**k}),None=>json!({"view":t.contrib.0})}).collect::<Vec<_>>(),"active":p.active})
        }
        Node::Split { axis, ratio, a, b } => {
            json!({"axis":if matches!(axis,Axis::X){"x"}else{"y"},"ratio":ratio,"a":node(a),"b":node(b)})
        }
    }
}
/// `(root, initial)` as JSON with contribution ids as strings.
pub(crate) fn encode(d: &Desktop) -> (Value, Option<Value>) {
    (node(&d.root), d.initial.as_ref().map(node))
}

#[derive(Default)]
struct Count {
    panes: usize,
    views: usize,
}
fn object<'a>(v: &'a Value, keys: &[&str]) -> Result<&'a Map<String, Value>, LayoutError> {
    let o = v.as_object().ok_or(LayoutError::Shape)?;
    if o.keys().any(|k| !keys.contains(&k.as_str())) {
        return Err(LayoutError::Shape);
    }
    Ok(o)
}
fn ratio(v: Option<&Value>) -> Result<f64, LayoutError> {
    v.and_then(Value::as_f64)
        .filter(|r| r.is_finite())
        .ok_or(LayoutError::Shape)
}
fn axis(v: Option<&Value>) -> Result<Axis, LayoutError> {
    match v.and_then(Value::as_str) {
        Some("x") => Ok(Axis::X),
        Some("y") => Ok(Axis::Y),
        _ => Err(LayoutError::Shape),
    }
}
fn count_pane(c: &mut Count, tabs: usize) -> Result<(), LayoutError> {
    c.panes += 1;
    c.views += tabs;
    if c.panes > MAX_PANES || c.views > MAX_VIEWS {
        Err(LayoutError::Limit)
    } else {
        Ok(())
    }
}
fn decode_node(
    reg: &[ViewDecl],
    v: &Value,
    depth: usize,
    c: &mut Count,
) -> Result<Node, LayoutError> {
    if depth > MAX_DEPTH {
        return Err(LayoutError::Limit);
    }
    let o = v.as_object().ok_or(LayoutError::Shape)?;
    if o.contains_key("tabs") {
        let o = object(v, &["tabs", "active"])?;
        let tabs = o["tabs"].as_array().ok_or(LayoutError::Shape)?;
        count_pane(c, tabs.len())?;
        let tabs = tabs
            .iter()
            .map(|t| {
                let t = object(t, &["view", "key"])?;
                let name = t
                    .get("view")
                    .and_then(Value::as_str)
                    .ok_or(LayoutError::Shape)?;
                let contrib = reg
                    .iter()
                    .map(|d| d.id)
                    .find(|id| id.0 == name)
                    .ok_or(LayoutError::Unknown)?;
                let key = match t.get("key") {
                    None | Some(Value::Null) => None,
                    Some(k) => Some(Rc::<str>::from(k.as_str().ok_or(LayoutError::Shape)?)),
                };
                Ok(ViewRef { contrib, key })
            })
            .collect::<Result<Vec<_>, LayoutError>>()?;
        let active = o
            .get("active")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or(LayoutError::Shape)?;
        Ok(Node::Pane(Pane { tabs, active }))
    } else {
        let o = object(v, &["axis", "ratio", "a", "b"])?;
        let (axis, ratio) = (axis(o.get("axis"))?, ratio(o.get("ratio"))?);
        let a = decode_node(reg, o.get("a").ok_or(LayoutError::Shape)?, depth + 1, c)?;
        let b = decode_node(reg, o.get("b").ok_or(LayoutError::Shape)?, depth + 1, c)?;
        Ok(split(axis, ratio, a, b))
    }
}
pub(crate) fn decode(
    reg: &[ViewDecl],
    root: &Value,
    initial: Option<&Value>,
    bounds: Size,
    scale: f64,
) -> Result<Desktop, LayoutError> {
    let root = decode_node(reg, root, 1, &mut Count::default())?;
    let initial = initial
        .map(|i| decode_node(reg, i, 1, &mut Count::default()))
        .transpose()?;
    ops::restore(reg, root, initial, bounds, scale)
}
#[cfg(test)]
mod tests {
    use super::super::ops::fuzz::{apply, op};
    use super::super::tree::fixtures::*;
    use super::*;
    use proptest::prelude::*;
    /// serde_json without `float_roundtrip` may differ in the last digit.
    fn same(a: &Node, b: &Node) -> bool {
        match (a, b) {
            (Node::Pane(x), Node::Pane(y)) => x == y,
            (
                Node::Split {
                    axis: p,
                    ratio: r,
                    a: a1,
                    b: b1,
                },
                Node::Split {
                    axis: q,
                    ratio: s,
                    a: a2,
                    b: b2,
                },
            ) => p == q && (r - s).abs() < 1e-12 && same(a1, a2) && same(b1, b2),
            _ => false,
        }
    }
    fn round(d: &Desktop) -> Desktop {
        let (r, i) = encode(d);
        let s = serde_json::to_string(&(r, i)).unwrap();
        let (r, i): (Value, Option<Value>) = serde_json::from_str(&s).unwrap();
        decode(&reg(), &r, i.as_ref(), d.bounds, d.scale).unwrap()
    }
    #[test]
    fn default_round_trips_and_uses_strings() {
        let d = register_initial_default();
        let (r, _) = encode(&d);
        assert!(
            serde_json::to_string(&r)
                .unwrap()
                .contains("\"gui.session\"")
        );
        let back = round(&d);
        assert!(same(&d.root, &back.root));
        assert!(same(
            d.initial.as_ref().unwrap(),
            back.initial.as_ref().unwrap()
        ));
    }
    fn register_initial_default() -> Desktop {
        ops::register_initial(&desk(1280., 752.))
    }
    #[test]
    fn rejects_unknown_ids_fields_and_shapes() {
        let r = reg();
        let b = Size { w: 800., h: 600. };
        assert!(decode(&r, &json!({"leaf":1}), None, b, 1.).is_err());
        let pane = |v: &str| json!({"tabs":[{"view":v}],"active":0});
        let ok = json!({"axis":"x","ratio":0.5,"a":pane("gui.project"),"b":pane("gui.command")});
        decode(&r, &ok, None, b, 1.).unwrap();
        assert_eq!(
            decode(
                &r,
                &json!({"axis":"x","ratio":0.5,"a":pane("gui.project"),"b":pane("gui.nope")}),
                None,
                b,
                1.
            ),
            Err(LayoutError::Unknown)
        );
        assert_eq!(
            decode(
                &r,
                &json!({"axis":"x","ratio":0.5,"a":pane("gui.project"),"b":pane("gui.command"),"extra":1}),
                None,
                b,
                1.
            ),
            Err(LayoutError::Shape)
        );
        assert_eq!(
            decode(
                &r,
                &json!({"axis":"z","ratio":0.5,"a":pane("gui.project"),"b":pane("gui.command")}),
                None,
                b,
                1.
            ),
            Err(LayoutError::Shape)
        );
        assert_eq!(
            decode(
                &r,
                &json!({"axis":"x","ratio":1.5,"a":pane("gui.project"),"b":pane("gui.command")}),
                None,
                b,
                1.
            ),
            Err(LayoutError::Shape)
        );
        assert_eq!(
            decode(&r, &json!({"tabs":[],"active":0}), None, b, 1.),
            Err(LayoutError::Shape)
        );
        assert_eq!(
            decode(
                &r,
                &json!({"tabs":[{"view":"gui.project","key":7}],"active":0}),
                None,
                b,
                1.
            ),
            Err(LayoutError::Shape)
        );
        assert_eq!(
            decode(
                &r,
                &json!({"tabs":[{"view":"gui.project"}],"active":-1}),
                None,
                b,
                1.
            ),
            Err(LayoutError::Shape)
        );
        assert_eq!(decode(&r, &json!(3), None, b, 1.), Err(LayoutError::Shape));
        assert_eq!(
            decode(&r, &pane("gui.session"), None, b, 1.),
            Err(LayoutError::Required)
        );
        assert_eq!(
            decode(&r, &ok, Some(&pane("gui.session")), b, 1.),
            Err(LayoutError::Required)
        );
        // a hostile deep tree stops at the depth limit without being built
        let mut deep = pane("gui.project");
        for _ in 0..200 {
            deep = json!({"axis":"x","ratio":0.5,"a":deep,"b":pane("gui.command")});
        }
        assert_eq!(decode(&r, &deep, None, b, 1.), Err(LayoutError::Limit));
    }
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]
        #[test]fn round_trip_after_any_ops(ops in proptest::collection::vec(op(),0..30)){
            let r=reg();let mut d=desk(1280.,752.);for o in &ops{d=apply(&d,&r,o);}
            let back=round(&d);assert!(same(&d.root,&back.root));
            match(&d.initial,&back.initial){(Some(a),Some(b))=>assert!(same(a,b)),(None,None)=>{},_=>panic!("initial")}
        }
    }
}
