//! Visual diff of two [`MetaNode`] trees into `vise.xml_patch.v1` ops.
//!
//! Paths are slash-separated. A repeated sibling tag becomes `Tag[index]`
//! (zero-based) unless a unique `name`, `handlingName`, or `type` attribute
//! can identify it (`Tag[@handlingName=COQUETTE]`, `Tag[@type=WITNESS]`).

use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

use vise_studio_api::{MetaNode, StudioResult, VpatchOpDto};

use crate::invalid;
use crate::psin::meta_tree_to_xml;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VpatchDocument {
    pub mod_name: String,
    pub priority: i64,
    pub target: String,
    pub ops: Vec<VpatchOpDto>,
}

pub fn diff_meta_trees(base: &MetaNode, edited: &MetaNode) -> Vec<VpatchOpDto> {
    let mut ops = Vec::new();
    diff_node("", base, edited, &mut ops);
    ops
}

fn diff_node(path: &str, base: &MetaNode, edited: &MetaNode, ops: &mut Vec<VpatchOpDto>) {
    let path = if path.is_empty() { &base.name } else { path };
    if base.name != edited.name || attributes_removed(base, edited) {
        // v1 cannot delete attributes or append a replacement to the document itself.
        ops.push(VpatchOpDto {
            op: "unsupported_root_replacement".into(),
            path: path.into(),
            payload: None,
        });
        return;
    }

    let old = element_children(base);
    let new = element_children(edited);
    let text_changed = text_of(base) != text_of(edited);
    let mut keep = 0;
    if !text_changed {
        let selectors = selectors_for(&old);
        let mut removals = Vec::new();
        // Only append_child can insert nodes. If a replacement is needed,
        // rebuild the suffix so interleaved siblings retain their order.
        for (index, a) in old.iter().enumerate() {
            let child_path = format!("{path}/{}", selectors[index]);
            let Some(b) = new.get(keep) else {
                removals.push(child_path);
                continue;
            };
            if a.name != b.name
                || attributes_removed(a, b)
                || (old.len() > 1 && identity(a) != identity(b))
            {
                removals.push(child_path);
                continue;
            }
            diff_node(&child_path, a, b, ops);
            keep += 1;
        }
        // The runtime resolves each path afresh. Remove high ordinals first.
        for path in removals.into_iter().rev() {
            ops.push(VpatchOpDto {
                op: "remove_node".into(),
                path,
                payload: None,
            });
        }
    }
    if text_changed {
        // set_text clears all existing children in the runtime.
        ops.push(VpatchOpDto {
            op: "set_text".into(),
            path: path.into(),
            payload: Some(text_of(edited).unwrap_or_default()),
        });
    }
    for child in &new[keep..] {
        ops.push(VpatchOpDto {
            op: "append_child".into(),
            path: path.into(),
            payload: Some(fragment_xml(child)),
        });
    }
    // Change identifying attributes last so descendant selectors still resolve.
    for (key, value) in &edited.attributes {
        if base.attributes.get(key) != Some(value) {
            ops.push(set_attr(path.into(), key, value));
        }
    }
}

fn attributes_removed(base: &MetaNode, edited: &MetaNode) -> bool {
    base.attributes
        .keys()
        .any(|key| !edited.attributes.contains_key(key))
}

fn set_attr(path: String, attr: &str, value: &str) -> VpatchOpDto {
    VpatchOpDto {
        op: "set_attr".into(),
        path,
        payload: Some(json!({ "attr": attr, "value": value }).to_string()),
    }
}

fn text_of(node: &MetaNode) -> Option<String> {
    let parts: Vec<&str> = node
        .children
        .iter()
        .filter(|c| c.name == "#text")
        .filter_map(|c| c.attributes.get("value").map(String::as_str))
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.concat())
    }
}

fn element_children(node: &MetaNode) -> Vec<&MetaNode> {
    node.children.iter().filter(|c| c.name != "#text").collect()
}

fn identity(node: &MetaNode) -> Option<String> {
    identities_for_node(node).next()
}

fn identities_for_node(node: &MetaNode) -> impl Iterator<Item = String> + '_ {
    ["handlingName", "name", "type", "Name", "id", "key"]
        .into_iter()
        .flat_map(move |key| {
            let attr = node
                .attributes
                .get(key)
                .filter(|v| !v.is_empty() && !v.contains(']'))
                .map(|v| format!("@{key}={v}"));
            let children = node
                .children
                .iter()
                .filter(move |c| c.name == key)
                .filter_map(text_of)
                .filter(|v| !v.is_empty() && !v.contains(']') && v.trim() == v)
                .map(move |v| format!("{key}={v}"));
            attr.into_iter().chain(children)
        })
}

fn selectors_for(kids: &[&MetaNode]) -> Vec<String> {
    let mut counts = BTreeMap::new();
    let mut identities = BTreeMap::new();
    for kid in kids {
        *counts.entry(&kid.name).or_insert(0usize) += 1;
        for id in identities_for_node(kid) {
            *identities.entry((&kid.name, id)).or_insert(0usize) += 1;
        }
    }
    let mut seen = BTreeMap::new();
    kids.iter()
        .map(|kid| {
            let name = &kid.name;
            let index = seen.entry(name).or_insert(0usize);
            let ordinal = *index;
            *index += 1;
            match identities_for_node(kid).find(|id| identities[&(name, id.clone())] == 1) {
                Some(id) => format!("{name}[{id}]"),
                _ if counts[name] > 1 => format!("{name}[{ordinal}]"),
                _ => name.clone(),
            }
        })
        .collect()
}

fn fragment_xml(node: &MetaNode) -> String {
    let xml = meta_tree_to_xml(node);
    xml.lines()
        .skip(1)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

pub fn vpatch_to_json(doc: &VpatchDocument) -> StudioResult<String> {
    if doc.ops.len() > 4096 || i32::try_from(doc.priority).is_err() || doc.mod_name.len() > 256 {
        return Err(invalid(
            "vpatch exceeds v1 operation, priority or mod name limits",
        ));
    }
    if doc.target.is_empty() || doc.mod_name.is_empty() {
        return Err(invalid("vpatch needs mod and target"));
    }
    let ops: Vec<Value> = doc
        .ops
        .iter()
        .map(op_to_json)
        .collect::<StudioResult<_>>()?;
    let body = PatchBody {
        schema: "vise.xml_patch.v1",
        mod_name: &doc.mod_name,
        priority: doc.priority,
        target: &doc.target,
        ops: &ops,
    };
    serde_json::to_string_pretty(&body).map_err(|e| invalid(e.to_string()))
}

fn op_to_json(op: &VpatchOpDto) -> StudioResult<Value> {
    if op.path.is_empty() || op.path.len() > 4096 {
        return Err(invalid("empty or oversized vpatch path"));
    }
    match op.op.as_str() {
        "set_attr" => {
            let parsed: Value = serde_json::from_str(op.payload.as_deref().unwrap_or(""))
                .map_err(|_| invalid("set_attr requires an attribute and a value"))?;
            let attr = parsed["attr"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| invalid("missing attribute name"))?;
            let value = parsed["value"]
                .as_str()
                .ok_or_else(|| invalid("missing attribute value"))?;
            Ok(json!({ "op": "set_attr", "path": op.path, "attr": attr, "value": value }))
        }
        "set_text" => Ok(json!({
            "op": "set_text",
            "path": op.path,
            "value": op.payload.clone().unwrap_or_default()
        })),
        "append_child" => Ok(json!({
            "op": "append_child",
            "path": op.path,
            "xml": op.payload.clone().unwrap_or_default()
        })),
        "unsupported_root_replacement" => Err(invalid(
            "vise.xml_patch.v1 cannot rename the root or remove a root attribute",
        )),
        "remove_node" => Ok(json!({ "op": "remove_node", "path": op.path })),
        "scale_attr" | "add_attr" | "bitset_set" | "bitset_clear" | "upsert_item" => {
            let extra: Value =
                serde_json::from_str(op.payload.as_deref().unwrap_or("{}")).unwrap_or(Value::Null);
            if !extra.is_object() || extra.get("op").is_some() || extra.get("path").is_some() {
                return Err(invalid("invalid vpatch operation payload"));
            }
            let mut obj = json!({ "op": op.op, "path": op.path });
            if let (Some(map), Some(extra_map)) = (obj.as_object_mut(), extra.as_object()) {
                for (k, v) in extra_map {
                    map.insert(k.clone(), v.clone());
                }
            }
            Ok(obj)
        }
        other => Err(invalid(format!("unknown vpatch op {other}"))),
    }
}

#[derive(Serialize)]
struct PatchBody<'a> {
    schema: &'a str,
    #[serde(rename = "mod")]
    mod_name: &'a str,
    priority: i64,
    target: &'a str,
    ops: &'a [Value],
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(name: &str, attrs: &[(&str, &str)], children: Vec<MetaNode>) -> MetaNode {
        let mut attributes = BTreeMap::new();
        for (k, v) in attrs {
            attributes.insert((*k).to_string(), (*v).to_string());
        }
        MetaNode {
            name: name.into(),
            kind: "element".into(),
            attributes,
            children,
        }
    }

    fn text_el(name: &str, text: &str) -> MetaNode {
        el(
            name,
            &[],
            vec![MetaNode {
                name: "#text".into(),
                kind: "text".into(),
                attributes: BTreeMap::from([("value".into(), text.into())]),
                children: vec![],
            }],
        )
    }

    #[test]
    fn diff_emits_xml_patch_ops() {
        let base = el(
            "CHandlingDataMgr",
            &[],
            vec![el(
                "HandlingData",
                &[],
                vec![el(
                    "Item",
                    &[("handlingName", "COQUETTE")],
                    vec![text_el("fInitialDriveMaxFlatVel", "160")],
                )],
            )],
        );
        let edited = el(
            "CHandlingDataMgr",
            &[],
            vec![el(
                "HandlingData",
                &[],
                vec![el(
                    "Item",
                    &[("handlingName", "COQUETTE")],
                    vec![
                        text_el("fInitialDriveMaxFlatVel", "168"),
                        el("Item", &[("type", "WITNESS")], vec![]),
                    ],
                )],
            )],
        );
        let ops = diff_meta_trees(&base, &edited);
        assert!(ops.iter().any(|op| op.op == "set_text"
            && op
                .path
                .ends_with("Item[@handlingName=COQUETTE]/fInitialDriveMaxFlatVel")
            && op.payload.as_deref() == Some("168")));
        assert!(ops.iter().any(|op| op.op == "append_child"
            && op
                .payload
                .as_deref()
                .is_some_and(|p| p.contains("WITNESS") || p.contains("type"))));
        let doc = VpatchDocument {
            mod_name: "handling-tuner".into(),
            priority: 200,
            target: "common:/data/handling.meta".into(),
            ops,
        };
        let json = vpatch_to_json(&doc).unwrap();
        let parsed: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["schema"], "vise.xml_patch.v1");
        assert_eq!(parsed["mod"], "handling-tuner");
        assert_eq!(parsed["priority"], 200);
        assert_eq!(parsed["target"], "common:/data/handling.meta");
        let ops = parsed["ops"].as_array().unwrap();
        assert!(ops
            .iter()
            .any(|op| op["op"] == "set_text" && op["value"] == "168"));
        assert!(ops
            .iter()
            .any(|op| op["op"] == "append_child" && op.get("xml").is_some()));
    }

    #[test]
    fn predicates_follow_the_source_of_the_key() {
        let base = el(
            "Root",
            &[],
            vec![
                el("Item", &[("name", "A")], vec![]),
                el("Item", &[], vec![text_el("handlingName", "B")]),
            ],
        );
        let mut edited = base.clone();
        for child in &mut edited.children {
            child.attributes.insert("speed".into(), "12".into());
        }
        let ops = diff_meta_trees(&base, &edited);
        assert_eq!(ops[0].path, "Root/Item[@name=A]");
        assert_eq!(ops[1].path, "Root/Item[handlingName=B]");
        assert_eq!(
            op_to_json(&ops[0]).unwrap(),
            json!({
                "op":"set_attr", "path":"Root/Item[@name=A]", "attr":"speed", "value":"12"
            })
        );
    }

    #[test]
    fn duplicate_identifiers_use_ordinals_and_removal_preserves_order() {
        let item = el("Item", &[("type", "same"), ("x", "1")], vec![]);
        let base = el("Root", &[], vec![item.clone(), item.clone(), item]);
        let mut edited = base.clone();
        edited.children[0].attributes.insert("x".into(), "2".into());
        edited.children[1].attributes.remove("x");
        let ops = diff_meta_trees(&base, &edited);
        assert_eq!(ops[0].path, "Root/Item[0]");
        assert_eq!(ops[1].path, "Root/Item[2]");
        assert_eq!(ops[2].path, "Root/Item[1]");
        assert_eq!(ops[2].op, "remove_node");
        assert_eq!(ops[3].op, "append_child");
        assert!(!op_to_json(&ops[3]).unwrap()["xml"]
            .as_str()
            .unwrap()
            .contains(" x="));
        assert!(op_to_json(&diff_meta_trees(&base.children[1], &edited.children[1])[0]).is_err());
    }

    #[test]
    fn clearing_text_emits_empty_value() {
        let ops = diff_meta_trees(&text_el("Name", "A"), &el("Name", &[], vec![]));
        assert_eq!(op_to_json(&ops[0]).unwrap()["value"], "");
    }

    #[test]
    fn deletion_keeps_the_surviving_named_sibling() {
        let a = el("Item", &[("name", "a")], vec![]);
        let b = el("Item", &[("name", "b")], vec![]);
        let ops = diff_meta_trees(
            &el("Root", &[], vec![a, b.clone()]),
            &el("Root", &[], vec![b]),
        );
        assert_eq!(ops.len(), 1);
        assert_eq!(
            op_to_json(&ops[0]).unwrap(),
            json!({"op":"remove_node","path":"Root/Item[@name=a]"})
        );
    }
}
