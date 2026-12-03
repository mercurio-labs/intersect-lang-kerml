//! The outline of one source, and the search over a project's names.
use crate::{Host, byte_position, model_nodes_in_resources};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

// Deeper nesting than the parser accepts cannot occur.
const DEPTH: usize = 512;

/// The editor protocol's symbol kind for an element of `class`.
fn symbol_kind(class: &str) -> u8 {
    if class.ends_with("Package") {
        4 // Package
    } else if class.ends_with("Namespace") {
        3 // Namespace
    } else if class.contains("Enumeration") {
        10 // Enum
    } else if class.contains("Interface") {
        11 // Interface
    } else if class.ends_with("Definition") || class.ends_with("Class") {
        5 // Class
    } else {
        7 // Property
    }
}

fn range(text: &str, node: &Value) -> Value {
    let at = |field: &str| byte_position(text, node[field].as_u64().unwrap_or(0) as usize);
    json!({"start": at("start"), "end": at("end")})
}

fn outline(
    parent: Option<&str>,
    children: &BTreeMap<Option<&str>, Vec<&Value>>,
    text: &str,
    depth: usize,
) -> Vec<Value> {
    if depth > DEPTH {
        return vec![];
    }
    children
        .get(&parent)
        .into_iter()
        .flatten()
        .map(|node| {
            let range = range(text, node);
            let class = node["class"].as_str().unwrap_or_default();
            json!({"name": node["name"], "detail": class, "kind": symbol_kind(class),
                   "range": range, "selectionRange": range,
                   "children": outline(node["id"].as_str(), children, text, depth + 1)})
        })
        .collect()
}

impl Host {
    /// The named elements one source declares, each inside the named element
    /// that contains it.
    pub(super) fn document_symbols(&self, params: &Value) -> Result<Value, String> {
        self.check_revision(params)?;
        let uri = params["textDocument"]["uri"]
            .as_str()
            .ok_or("Missing document URI")?;
        let nodes =
            model_nodes_in_resources(self.model()?, Some(&BTreeSet::from([uri.to_owned()])));
        let here: BTreeSet<&str> = nodes
            .iter()
            .filter_map(|node| node["id"].as_str())
            .collect();
        let mut children = BTreeMap::<Option<&str>, Vec<&Value>>::new();
        for node in &nodes {
            // An element whose container is in another source is a root here.
            let parent = node["parent"].as_str().filter(|id| here.contains(id));
            children.entry(parent).or_default().push(node);
        }
        let text = self.source(uri).unwrap_or("");
        Ok(Value::Array(outline(None, &children, text, 0)))
    }

    /// The project's named elements whose name contains `query`, whatever
    /// its case. Dependencies and the library are not searched.
    pub(super) fn workspace_symbols(&self, params: &Value) -> Result<Value, String> {
        self.check_revision(params)?;
        let query = params["query"]
            .as_str()
            .ok_or("Missing query")?
            .trim()
            .to_lowercase();
        let dependencies: BTreeSet<&str> = self
            .last_analysis
            .iter()
            .flat_map(|analysis| analysis["dependencyUris"].as_array())
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let project: BTreeSet<String> = self
            .sources
            .keys()
            .filter(|uri| !dependencies.contains(uri.as_str()))
            .cloned()
            .collect();
        let nodes = model_nodes_in_resources(self.model()?, Some(&project));
        let names: BTreeMap<&str, &Value> = nodes
            .iter()
            .filter_map(|node| Some((node["id"].as_str()?, &node["name"])))
            .collect();
        Ok(nodes
            .iter()
            .filter(|node| {
                node["name"]
                    .as_str()
                    .is_some_and(|name| name.to_lowercase().contains(&query))
            })
            .map(|node| {
                let uri = node["uri"].as_str().unwrap_or_default();
                let container = node["parent"].as_str().and_then(|id| names.get(id));
                json!({"name": node["name"],
                       "kind": symbol_kind(node["class"].as_str().unwrap_or_default()),
                       "containerName": container,
                       "location": {"uri": uri, "range": range(self.source(uri).unwrap_or(""), node)}})
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_outline_nests_each_element_in_its_container_and_maps_its_kind() {
        let text = "package P {\n  part def A { part b; }\n}\n";
        let nodes = [
            json!({"id": "p", "name": "P", "class": "Package", "parent": null, "start": 0, "end": 38}),
            json!({"id": "a", "name": "A", "class": "PartDefinition", "parent": "p", "start": 14, "end": 36}),
            json!({"id": "b", "name": "b", "class": "PartUsage", "parent": "a", "start": 27, "end": 34}),
            // Its container is declared in another source.
            json!({"id": "x", "name": "x", "class": "EnumerationDefinition", "parent": "elsewhere", "start": 0, "end": 1}),
        ];
        let here: BTreeSet<&str> = nodes
            .iter()
            .filter_map(|node| node["id"].as_str())
            .collect();
        let mut children = BTreeMap::<Option<&str>, Vec<&Value>>::new();
        for node in &nodes {
            let parent = node["parent"].as_str().filter(|id| here.contains(id));
            children.entry(parent).or_default().push(node);
        }
        let roots = outline(None, &children, text, 0);
        assert_eq!(roots.len(), 2);
        assert_eq!(
            (&roots[0]["name"], &roots[0]["kind"]),
            (&json!("P"), &json!(4))
        );
        let a = &roots[0]["children"][0];
        assert_eq!(
            (&a["name"], &a["kind"], &a["detail"]),
            (&json!("A"), &json!(5), &json!("PartDefinition"))
        );
        assert_eq!(
            a["range"],
            json!({"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 24}})
        );
        assert_eq!(a["children"][0]["name"], "b");
        assert_eq!(a["children"][0]["kind"], 7);
        assert_eq!(a["children"][0]["children"], json!([]));
        assert_eq!(roots[1]["kind"], 10);
        for (class, kind) in [
            ("LibraryPackage", 4),
            ("Namespace", 3),
            ("InterfaceUsage", 11),
            ("Class", 5),
        ] {
            assert_eq!(symbol_kind(class), kind, "{class}");
        }
    }
}
