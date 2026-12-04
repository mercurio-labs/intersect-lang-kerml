//! Handwritten: the general reads of the current model, `model/elements` and
//! `intersect/inspect`. A client that lists, opens and walks elements needs
//! no other request and no knowledge of the metamodel.
use super::{Host, name, value_json};
use intersect_model::core::frozen::FeatureKind;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The most elements one `model/elements` answer holds.
const PAGE: u64 = 4096;

impl Host {
    /// `model/elements`: the elements of a class, its subclasses included, a
    /// page at a time and in the model's own order.
    pub(super) fn elements(&self, params: &Value) -> Result<Value, String> {
        self.check_revision(params)?;
        let model = self.model()?;
        let metamodel = model.metamodel();
        let class = match &params["class"] {
            Value::Null => None,
            Value::String(key) => Some(
                metamodel
                    .class(key)
                    .ok_or_else(|| format!("Unknown metaclass {key}"))?,
            ),
            _ => return Err("Element class is a metaclass name".into()),
        };
        // Whose elements: the project's own files, those of what it uses as
        // well, or the standard library too.
        let scope = match &params["scope"] {
            Value::Null => "project",
            Value::String(scope)
                if matches!(scope.as_str(), "project" | "dependencies" | "all") =>
            {
                scope.as_str()
            }
            _ => return Err("Element scope is project, dependencies or all".into()),
        };
        let number = |field: &str, default: u64| match &params[field] {
            Value::Null => Ok(default),
            value => value
                .as_u64()
                .ok_or_else(|| format!("Element {field} is a whole number")),
        };
        let (offset, limit) = (number("offset", 0)?, number("limit", 256)?);
        if limit == 0 || limit > PAGE {
            return Err(format!("Element limit is from 1 to {PAGE}"));
        }
        let mut matching = model.objects().filter(|object| {
            let resource = object.resource();
            (match scope {
                "all" => true,
                "dependencies" => self.sources.contains_key(resource),
                _ => self.sources.contains_key(resource) && !self.dependencies.contains(resource),
            }) && class.is_none_or(|class| metamodel.is_a(object.class(), class))
        });
        let skipped = usize::try_from(offset).map_err(|_| "Element offset is too large")?;
        let elements: Vec<Value> = matching
            .by_ref()
            .skip(skipped)
            .take(limit as usize)
            .map(|object| json!({"id": object.identity(), "class": object.class_key(), "name": name(object)}))
            .collect();
        // Where the next page starts, when there is one.
        let next = matching
            .next()
            .map(|_| offset.saturating_add(elements.len() as u64));
        Ok(json!({"revision": self.revision, "elements": elements, "next": next}))
    }

    /// `intersect/inspect`: one element with its stored values, where it is,
    /// what contains it, what it contains and every class it is an instance
    /// of.
    pub(super) fn inspect(&self, params: &Value) -> Result<Value, String> {
        let id = params["id"].as_str().ok_or("Missing element id")?;
        let model = self.model()?;
        let metamodel = model.metamodel();
        let object = model
            .lookup(id)
            .ok_or("Element no longer exists in the current model")?;
        let class = metamodel
            .class_info(object.class())
            .ok_or("Missing class metadata")?;
        let values: BTreeMap<_, _> = class
            .stored
            .iter()
            .filter_map(|feature| {
                object
                    .get(*feature)
                    .map(|value| (metamodel.feature_name(*feature), value_json(model, value)))
            })
            .collect();
        let children: Vec<&str> = class
            .stored
            .iter()
            .filter(|feature| {
                metamodel
                    .feature_info(**feature)
                    .is_some_and(|info| info.kind == FeatureKind::Containment)
            })
            .flat_map(|feature| object.refs(*feature))
            .map(|child| child.identity())
            .collect();
        let container = object.container().map(|(parent, feature)| {
            json!({"id": parent.identity(), "feature": metamodel.feature_name(feature)})
        });
        // The element's class and every class above it.
        let schema = metamodel.schema();
        let mut classes = BTreeSet::new();
        let mut pending = vec![object.class_key()];
        while let Some(key) = pending.pop() {
            if classes.insert(key)
                && let Some(class) = schema.classes.get(key)
            {
                pending.extend(class.parents.iter().map(String::as_str));
            }
        }
        Ok(
            json!({"id": id, "class": object.class_key(), "classes": classes,
            "resource": object.resource(), "range": self.range(object), "values": values,
            "container": container, "children": children, "revision": self.revision}),
        )
    }
}
