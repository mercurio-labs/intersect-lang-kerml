//! Narrows a completion list to what can be written at the cursor.
//!
//! Completion resolves a reference from the names in scope at the cursor and
//! otherwise falls back to every keyword of the language. This narrows that
//! fallback, and offers the project's and the library's own names where
//! nothing resolved, for instance while the line being typed still has a
//! syntax error. It never removes a name that resolved, and a name it offers
//! that did not resolve says so: `"resolves": false`.

use serde_json::{Value, json};

/// A name that can be offered where nothing resolved.
pub(crate) struct Known {
    pub name: String,
    pub class: String,
    /// For a standard library name: the top-level package that declares it.
    pub home: Option<String>,
}

/// Where the completion was asked for.
pub(crate) struct Cursor<'a> {
    /// The text of the cursor's line, up to the cursor.
    pub before: &'a str,
    /// The range an offered name replaces: the word at the cursor.
    pub range: Value,
}

// Keywords that start a declaration whose next word is `def` or a new name.
const DECLARES: &str = "part attribute port item action state requirement constraint connection interface allocation analysis calc case concern enum flow metadata occurrence rendering verification view viewpoint";
// What a new member most often starts with, ahead of the other keywords.
const COMMON: &str = "part attribute port item action state requirement constraint package import private public connect interface enum view doc comment";
const TYPES: &str = "DataType Class Structure Classifier Behavior Function Predicate Interaction Association AssociationStructure Enumeration";
// The most names offered where nothing resolved.
const OFFERED: usize = 50;

fn listed(list: &str, word: &str) -> bool {
    list.split(' ').any(|item| item == word)
}
fn word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}
/// `text` split before its last run of word characters.
fn last_word(text: &str) -> (&str, &str) {
    let start = text
        .char_indices()
        .rev()
        .find(|(_, c)| !word_char(*c))
        .map_or(0, |(at, c)| at + c.len_utf8());
    text.split_at(start)
}
fn plain_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && name.chars().all(word_char)
}
fn type_like(class: &str) -> bool {
    class.ends_with("Definition") || listed(TYPES, class)
}
fn package_like(class: &str) -> bool {
    matches!(class, "Package" | "LibraryPackage")
}
fn lexical(item: &Value) -> bool {
    matches!(item["kind"].as_u64(), Some(14 | 15))
}

/// "PartDefinition" as words: "Part definition".
pub(crate) fn plain_class(name: &str) -> String {
    let mut plain = String::with_capacity(name.len() + 4);
    let mut previous = None::<char>;
    for c in name.chars() {
        if c.is_ascii_uppercase()
            && previous.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit())
        {
            plain.push(' ');
            plain.push(c.to_ascii_lowercase());
        } else {
            plain.push(c);
        }
        previous = Some(c);
    }
    plain
}

/// After `part ` or `part def `: the keyword, and whether `def` followed it.
fn declaration(before: &str) -> Option<(&str, bool)> {
    let head = before.trim_end();
    if head.len() == before.len() {
        return None;
    }
    let (rest, word) = last_word(head);
    let (rest, keyword, def) =
        if word == "def" && rest.ends_with(char::is_whitespace) && !rest.trim_end().is_empty() {
            let (rest, keyword) = last_word(rest.trim_end());
            (rest, keyword, true)
        } else {
            (rest, word, false)
        };
    let starts = rest
        .chars()
        .last()
        .is_none_or(|c| c.is_whitespace() || ";{}".contains(c));
    (starts && (listed(DECLARES, keyword) || matches!(keyword, "package" | "namespace")))
        .then_some((keyword, def))
}

/// What a name is being written as.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Reference {
    /// After `:`, `typed by` or `defined by`: a type.
    Type,
    /// After `import`: a package.
    Import,
    /// After `:>`, `:>>`, `specializes`, `subsets` or `redefines`.
    Other,
}

/// The reference operator `text` ends with.
fn operator(text: &str) -> Option<Reference> {
    let text = text.trim_end();
    if text.ends_with(":>") || text.ends_with(":>>") {
        return Some(Reference::Other);
    }
    if text.ends_with("::") {
        return None;
    }
    if text.ends_with(':') {
        return Some(Reference::Type);
    }
    let (rest, word) = last_word(text);
    match word {
        "import" => Some(Reference::Import),
        "specializes" | "subsets" | "redefines" => Some(Reference::Other),
        "by" if rest.ends_with(char::is_whitespace) => {
            matches!(last_word(rest.trim_end()).1, "defined" | "typed").then_some(Reference::Type)
        }
        _ => None,
    }
}

/// A reference being written at the end of `before`, with what is typed of
/// it so far. Not inside a qualified name: there the members are listed.
fn reference(before: &str) -> Option<(Reference, &str)> {
    let (rest, typed) = last_word(before);
    if rest.trim_end().ends_with("::") {
        return None;
    }
    // `import private Na`: a visibility word may come between.
    let after_visibility = |rest: &'_ str| -> Option<Reference> {
        let spaced = rest.ends_with(char::is_whitespace);
        let (earlier, word) = last_word(rest.trim_end());
        operator(rest).or_else(|| {
            (spaced && matches!(word, "private" | "public"))
                .then(|| operator(earlier))
                .flatten()
        })
    };
    if typed.is_empty() || typed.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
        if let Some(found) = after_visibility(rest) {
            return Some((found, typed));
        }
    }
    // Nothing typed yet, and the cursor directly follows the operator's word.
    after_visibility(before).map(|found| (found, ""))
}

/// `result` (`{"isIncomplete", "items"}`) narrowed for `cursor`, with names
/// from `project` and `library` where nothing resolved.
pub(crate) fn narrow(
    mut result: Value,
    cursor: &Cursor<'_>,
    project: &[Known],
    library: &[Known],
) -> Value {
    let Some(items) = result["items"].as_array_mut() else {
        return result;
    };
    let all_lexical = !items.is_empty() && items.iter().all(lexical);

    // `part |` and `part def |`: the next word is a name the modeller makes
    // up, or `def`. No other keyword can follow.
    if let (Some((keyword, def)), true) = (declaration(cursor.before), all_lexical) {
        let offered = if def || matches!(keyword, "package" | "namespace") {
            vec![]
        } else {
            vec![json!({
                "label": "def", "kind": 14, "sortText": "0def",
                "detail": format!("Define a kind of {keyword}, to use as a type"),
                "textEdit": {"range": cursor.range, "newText": "def"},
            })]
        };
        return json!({"isIncomplete": false, "items": offered});
    }

    if let Some((reference, typed)) = reference(cursor.before) {
        // With nothing typed, operator-named library functions such as `#`
        // can resolve; a name starts with a letter.
        items.retain(|item| {
            !lexical(item)
                && item["label"].as_str().is_some_and(|label| {
                    label.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '\'')
                })
        });
        if !items.is_empty() {
            return result;
        }
        let typed_lower = typed.to_lowercase();
        let fits = |known: &Known| {
            known.name.to_lowercase().starts_with(&typed_lower)
                && plain_name(&known.name)
                && match reference {
                    Reference::Import => package_like(&known.class),
                    Reference::Type => type_like(&known.class),
                    Reference::Other => true,
                }
        };
        let mut offered = Vec::<Value>::new();
        let mut seen = std::collections::BTreeSet::<&str>::new();
        let mut offer = |known: &'_ Known, rank: &str, detail: String| {
            offered.push(json!({
                "label": known.name, "kind": if package_like(&known.class) { 9 } else { 7 },
                "detail": detail, "sortText": format!("{rank}{}", known.name),
                "resolves": false,
                "textEdit": {"range": cursor.range, "newText": known.name},
            }));
        };
        for known in project.iter().filter(|known| fits(known)) {
            if seen.len() < OFFERED && seen.insert(&known.name) {
                offer(
                    known,
                    "0",
                    format!("{} in this project", plain_class(&known.class)),
                );
            }
        }
        // The library is large: wait for two letters, and say what the name
        // needs before it resolves.
        if typed.chars().count() >= 2 {
            for known in library.iter().filter(|known| fits(known)) {
                if seen.len() < OFFERED && seen.insert(&known.name) {
                    let class = plain_class(&known.class);
                    offer(
                        known,
                        "1",
                        match &known.home {
                            Some(home) => format!("{class} in {home} · needs import {home}::*"),
                            None => format!("{class} in the standard library"),
                        },
                    );
                }
            }
        }
        // Ask again as the modeller types: the list depends on what is typed.
        return json!({"isIncomplete": true, "items": offered});
    }

    // A new member: snippets first, then the keywords a member usually
    // starts with, then the rest.
    if all_lexical {
        for item in items {
            let label = item["label"].as_str().unwrap_or_default();
            let rank = match item["kind"].as_u64() {
                Some(15) => "0",
                _ if listed(COMMON, label) => "1",
                _ => "2",
            };
            item["sortText"] = format!("{rank}{label}").into();
        }
    }
    result
}

/// The library's named elements as names to offer: its top-level packages,
/// and their members (`{"id", "name", "class", "parent"}` each).
pub(crate) fn library_known(nodes: &[Value]) -> Vec<Known> {
    let by_id: std::collections::BTreeMap<&str, &Value> = nodes
        .iter()
        .filter_map(|node| Some((node["id"].as_str()?, node)))
        .collect();
    let mut known = vec![];
    for node in nodes {
        let (Some(name), Some(class)) = (
            node["name"].as_str().filter(|name| !name.is_empty()),
            node["class"].as_str(),
        ) else {
            continue;
        };
        let home = match node["parent"].as_str() {
            None if package_like(class) => None,
            None => continue,
            Some(parent) => match by_id.get(parent) {
                Some(owner)
                    if owner["parent"].is_null()
                        && owner["class"].as_str().is_some_and(package_like) =>
                {
                    match owner["name"].as_str().filter(|home| !home.is_empty()) {
                        Some(home) => Some(home.to_owned()),
                        None => continue,
                    }
                }
                _ => continue,
            },
        };
        known.push(Known {
            name: name.to_owned(),
            class: class.to_owned(),
            home,
        });
    }
    known
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyword(label: &str) -> Value {
        json!({"label": label, "kind": 14, "detail": "Lexical keyword"})
    }
    fn snippet(label: &str) -> Value {
        json!({"label": label, "kind": 15})
    }
    fn resolved(label: &str) -> Value {
        json!({"label": label, "kind": 7, "sortText": format!("0{label}")})
    }
    fn known(name: &str, class: &str, home: Option<&str>) -> Known {
        Known {
            name: name.to_owned(),
            class: class.to_owned(),
            home: home.map(str::to_owned),
        }
    }
    fn project() -> Vec<Known> {
        vec![
            known("Wheel", "PartDefinition", None),
            known("Garage", "Package", None),
            known("wheels", "PartUsage", None),
        ]
    }
    fn library() -> Vec<Known> {
        vec![
            known("Real", "DataType", Some("ScalarValues")),
            known("ScalarValues", "LibraryPackage", None),
            known("Rational", "DataType", Some("ScalarValues")),
        ]
    }
    fn narrowed(items: Vec<Value>, before: &str) -> Value {
        narrow(
            json!({"isIncomplete": false, "items": items}),
            &Cursor {
                before,
                range: json!("R"),
            },
            &project(),
            &library(),
        )
    }
    fn labels(result: &Value) -> Vec<&str> {
        result["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["label"].as_str())
            .collect()
    }

    #[test]
    fn after_a_declaring_keyword_only_def_or_a_new_name_can_follow() {
        let every = || vec![keyword("part"), keyword("def"), snippet("package")];
        let offered = narrowed(every(), "  part ");
        assert_eq!(labels(&offered), ["def"]);
        assert_eq!(
            offered["items"][0],
            json!({"label": "def", "kind": 14, "sortText": "0def",
                   "detail": "Define a kind of part, to use as a type",
                   "textEdit": {"range": "R", "newText": "def"}})
        );
        // A name is made up after these: nothing is offered.
        for before in ["part def ", "{ package ", "namespace ", ";attribute\tdef  "] {
            assert!(labels(&narrowed(every(), before)).is_empty(), "{before:?}");
        }
        // Not a declaration: a keyword inside a longer word, or still being typed.
        assert_eq!(labels(&narrowed(every(), "depart ")).len(), 3);
        assert_eq!(labels(&narrowed(every(), "part")).len(), 3);
        // A name that resolved is never removed.
        assert_eq!(
            labels(&narrowed(vec![resolved("Wheel")], "part ")),
            ["Wheel"]
        );
    }

    #[test]
    fn a_reference_keeps_what_resolved_and_drops_keywords() {
        let result = narrowed(
            vec![resolved("Wheel"), resolved("#"), keyword("part")],
            "part w : Wh",
        );
        assert_eq!(labels(&result), ["Wheel"]);
        assert_eq!(result["isIncomplete"], false);
        assert_eq!(
            labels(&narrowed(vec![resolved("wheels")], "part x :>> ")),
            ["wheels"]
        );
    }

    #[test]
    fn where_nothing_resolved_the_project_s_names_are_offered_by_what_fits() {
        // A type: definitions only.
        let typing = narrowed(vec![keyword("part")], "part w : ");
        assert_eq!(labels(&typing), ["Wheel"]);
        assert_eq!(typing["isIncomplete"], true);
        assert_eq!(
            typing["items"][0],
            json!({"label": "Wheel", "kind": 7, "sortText": "0Wheel",
                   "detail": "Part definition in this project", "resolves": false,
                   "textEdit": {"range": "R", "newText": "Wheel"}})
        );
        assert_eq!(labels(&narrowed(vec![], "part w defined by W")), ["Wheel"]);
        assert_eq!(labels(&narrowed(vec![], "part w typed  by ")), ["Wheel"]);
        // An import: packages only, also after a visibility word.
        assert_eq!(labels(&narrowed(vec![], "private import ")), ["Garage"]);
        assert_eq!(labels(&narrowed(vec![], "import private Ga")), ["Garage"]);
        assert_eq!(labels(&narrowed(vec![], "import")), ["Garage"]);
        // A specialization or redefinition: any name.
        assert_eq!(
            labels(&narrowed(vec![], "part x :> ")),
            ["Wheel", "Garage", "wheels"]
        );
        assert_eq!(
            labels(&narrowed(vec![], "part x :>> wh")),
            ["Wheel", "wheels"]
        );
        assert_eq!(
            labels(&narrowed(vec![], "part x subsets wh")),
            ["Wheel", "wheels"]
        );
        // Inside a qualified name the members are the engine's to list.
        assert_eq!(
            labels(&narrowed(vec![keyword("part")], "part w : Garage::")),
            ["part"]
        );
        assert_eq!(
            labels(&narrowed(vec![keyword("part")], "part w : Garage::Wh")),
            ["part"]
        );
    }

    #[test]
    fn the_library_is_offered_after_two_letters_with_the_import_it_needs() {
        assert!(labels(&narrowed(vec![], "attribute x : R")).is_empty());
        let offered = narrowed(vec![], "attribute x : Ra");
        assert_eq!(labels(&offered), ["Rational"]);
        assert_eq!(
            offered["items"][0]["detail"],
            "Data type in ScalarValues · needs import ScalarValues::*"
        );
        assert_eq!(offered["items"][0]["sortText"], "1Rational");
        let package = narrowed(vec![], "import Sc");
        assert_eq!(labels(&package), ["ScalarValues"]);
        assert_eq!(package["items"][0]["kind"], 9);
        assert_eq!(
            package["items"][0]["detail"],
            "Library package in the standard library"
        );
    }

    #[test]
    fn a_new_member_ranks_snippets_then_common_keywords_then_the_rest() {
        let result = narrowed(
            vec![keyword("abstract"), keyword("part"), snippet("part def")],
            "  ",
        );
        let ranks: Vec<_> = result["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|item| item["sortText"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(ranks, ["2abstract", "1part", "0part def"]);
        // A list with a resolved name in it is left as it is.
        let mixed = narrowed(vec![resolved("Wheel"), keyword("part")], "  ");
        assert_eq!(mixed["items"][1].get("sortText"), None);
    }

    #[test]
    fn library_names_are_top_level_packages_and_their_members() {
        let names = library_known(&[
            json!({"id": "1", "name": "ScalarValues", "class": "LibraryPackage", "parent": null}),
            json!({"id": "2", "name": "Real", "class": "DataType", "parent": "1"}),
            json!({"id": "3", "name": "Inner", "class": "Package", "parent": "1"}),
            json!({"id": "4", "name": "Deep", "class": "DataType", "parent": "3"}),
            json!({"id": "5", "name": "Loose", "class": "DataType", "parent": null}),
        ]);
        let listed: Vec<_> = names
            .iter()
            .map(|known| (known.name.as_str(), known.home.as_deref()))
            .collect();
        assert_eq!(
            listed,
            [
                ("ScalarValues", None),
                ("Real", Some("ScalarValues")),
                ("Inner", Some("ScalarValues"))
            ]
        );
        assert_eq!(plain_class("AssociationStructure"), "Association structure");
    }
}
