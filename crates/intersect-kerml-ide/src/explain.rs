//! Says each diagnostic of an analysis in the modeller's terms.
//!
//! The engine reports a problem in its own terms: a parser state, an element
//! address. Each client used to rewrite those sentences itself, each a little
//! differently, by reading the message. This is the one place that does it,
//! and it reads the diagnostic's fields (`phase`, `code`, `feature`, `name`,
//! `candidates`), not its wording.
//!
//! Nothing reported is changed or dropped. The engine's own sentence stays in
//! `message`. Beside it each diagnostic gains:
//!
//! - `explanation`: `{"message", "hint"?}`, what is wrong and what to try;
//! - `follows`: `true` when the problem is only a consequence of another one;
//! - `fixes`: `[{"title", "edits": [{"uri", "range", "newText"}]}]`, when one
//!   change to the source would settle it.

use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// What an explanation may draw on besides the diagnostic itself.
pub(crate) struct Context<'a> {
    /// The text of each project source, by the name the host knows it by.
    pub sources: &'a BTreeMap<String, String>,
    /// Names the project declares, for "did you mean".
    pub project_names: &'a BTreeSet<String>,
    /// Standard library names and the top-level packages that declare each.
    pub library: &'a BTreeMap<String, Vec<String>>,
}

struct Explained {
    message: String,
    hint: Option<String>,
    follows: bool,
    fix: Option<Value>,
}
impl Explained {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            hint: None,
            follows: false,
            fix: None,
        }
    }
    fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

const FOLLOWS_SYNTAX: &str = "This should clear once the syntax problem above is fixed.";

fn code(text: &str) -> String {
    format!("`{text}`")
}

/// Adds `explanation`, and `follows` and `fixes` where they apply, to each
/// diagnostic.
pub(crate) fn explain(diagnostics: &mut [Value], context: &Context<'_>) {
    // Some source has a syntax error, so it was not read and other problems
    // may only follow from that.
    let unread = diagnostics.iter().any(|d| d["phase"] == "parse");
    // A name that does not resolve is reported where it is linked, and may be
    // reported again when the structure is validated.
    let linked: BTreeSet<String> = diagnostics
        .iter()
        .filter(|d| d["phase"] == "link")
        .filter_map(|d| d["name"].as_str().map(str::to_owned))
        .collect();
    for diagnostic in diagnostics {
        let explained = one(diagnostic, context, unread, &linked);
        let Some(fields) = diagnostic.as_object_mut() else {
            continue;
        };
        let mut explanation = json!({"message": explained.message});
        if let Some(hint) = explained.hint {
            explanation["hint"] = hint.into();
        }
        fields.insert("explanation".into(), explanation);
        if explained.follows {
            fields.insert("follows".into(), true.into());
        }
        if let Some(fix) = explained.fix {
            fields.insert("fixes".into(), json!([fix]));
        }
    }
}

fn one(d: &Value, context: &Context<'_>, unread: bool, linked: &BTreeSet<String>) -> Explained {
    let message = d["message"].as_str().unwrap_or_default();
    let text = d["uri"]
        .as_str()
        .and_then(|uri| context.sources.get(uri))
        .map(String::as_str);
    if d["phase"] == "parse" {
        return match d["code"].as_str() {
            Some(code @ ("Syntax" | "TrailingInput" | "Lexical")) => syntax(d, code, text),
            _ => Explained::new(message),
        };
    }
    if d["code"] == "Unresolved"
        && let Some(name) = d["name"].as_str()
    {
        let linking = d["phase"] == "link";
        let mut explained = match d["candidates"].as_u64() {
            Some(count) if count > 1 => Explained::new(format!(
                "{} could mean {count} different elements here.",
                code(name)
            ))
            .hint(format!(
                "Write its package in front, as in {}.",
                code(&format!("Package::{name}"))
            )),
            // The lookup itself failed: a name it depends on is unresolved.
            None if linking => {
                let mut pending = Explained::new(format!(
                    "{} cannot be looked up until a name it depends on is resolved.",
                    code(name)
                ))
                .hint(if unread {
                    FOLLOWS_SYNTAX
                } else {
                    "Fix the other problems first. This one usually clears with them."
                });
                pending.follows = true;
                pending
            }
            _ => unresolved(d, name, text, context, unread),
        };
        // The same name, reported a second time by structural validation.
        if !linking && linked.contains(name) {
            explained.follows = true;
        }
        return explained;
    }
    if let Some((name, bases)) = inherited_duplicate(message) {
        return reserved(name, &bases);
    }
    Explained::new(without_address(message))
}

/// "KerML" for a `.kerml` source; "SysML" otherwise.
fn language(d: &Value) -> &'static str {
    let kerml = d["uri"]
        .as_str()
        .is_some_and(|uri| uri.to_ascii_lowercase().ends_with(".kerml"));
    if kerml { "KerML" } else { "SysML" }
}

fn syntax(d: &Value, kind: &str, text: Option<&str>) -> Explained {
    let language = language(d);
    let Some(text) = text else {
        return Explained::new(format!("This is not valid {language} here."));
    };
    let bare = code_only(text);
    let start = offset(text, &d["range"]["start"]);
    let end = offset(text, &d["range"]["end"]).max(start);
    let found = text[start..end].trim();
    let opened = bare.matches('{').count();
    let closed = bare.matches('}').count();
    if kind == "TrailingInput" {
        return if found == "}" && closed > opened {
            Explained::new(format!("This {} closes nothing.", code("}"))).hint(format!(
                "The file has {closed} {} and {opened} {}. Remove this one, or add the {} it belongs to.",
                code("}"),
                code("{"),
                code("{")
            ))
        } else if found.is_empty() {
            Explained::new("Nothing can follow the end of the model.")
        } else {
            Explained::new(format!(
                "Nothing can follow the end of the model, but {} does.",
                code(found)
            ))
        };
    }
    if kind == "Lexical" {
        let message = if found.is_empty() {
            format!("{language} cannot read a character here.")
        } else {
            format!("{language} cannot read {} here.", code(found))
        };
        return Explained::new(message).hint(
            "Look for a string that is missing its closing quote, or a symbol that does not belong.",
        );
    }
    let explained = Explained::new(if found.is_empty() {
        "The file ends before the model is complete.".to_owned()
    } else {
        format!("{language} does not expect {} here.", code(found))
    });
    if opened > closed {
        return explained.hint(format!(
            "A closing {} is missing: the file has {opened} {} and {closed} {}.",
            code("}"),
            code("{"),
            code("}")
        ));
    }
    // The parser stops at the first word it cannot place, which is often the
    // start of the line after the real mistake.
    let before = bare[..start].trim_end();
    match before.chars().last() {
        Some(last) if !";{}".contains(last) => {
            let earlier_line = bare[before.len()..start].contains('\n');
            explained.hint(if earlier_line {
                format!(
                    "The line before looks unfinished. It may be missing its {}.",
                    code(";")
                )
            } else {
                "Check the word just before it.".to_owned()
            })
        }
        _ => explained,
    }
}

fn unresolved(
    d: &Value,
    name: &str,
    text: Option<&str>,
    context: &Context<'_>,
    unread: bool,
) -> Explained {
    let feature = d["feature"].as_str().unwrap_or_default();
    let explained = Explained::new(match feature {
        "type" => format!("{} is not a known type here.", code(name)),
        "importedNamespace" => format!("There is no package named {} to import.", code(name)),
        "importedMembership" => format!("There is nothing named {} to import.", code(name)),
        _ => format!("Nothing named {} is known here.", code(name)),
    });
    let simple = name.rsplit("::").next().unwrap_or(name);
    // A name the project does declare: suggesting another would mislead.
    if context.project_names.contains(simple) {
        return explained.hint(if unread {
            format!("{} is declared in this project. {FOLLOWS_SYNTAX}", code(simple))
        } else {
            format!(
                "{} is declared in this project, but not where this name looks for it. Check the package written in front of it, or add an import.",
                code(simple)
            )
        });
    }
    let importing = feature.starts_with("imported");
    let homes = (!importing)
        .then(|| context.library.get(simple))
        .flatten()
        .map(Vec::as_slice)
        .unwrap_or_default();
    match homes {
        [] => {}
        [home] => {
            return explained.hint(format!(
                "{} is in the standard library package {home}. Add {} to the package that uses it.",
                code(simple),
                code(&format!("private import {home}::*;"))
            ));
        }
        many => {
            let listed: Vec<&str> = many.iter().take(3).map(String::as_str).collect();
            return explained.hint(format!(
                "{} is declared in more than one standard library package ({}). Import the one you mean.",
                code(simple),
                listed.join(", ")
            ));
        }
    }
    let close = nearest(simple, context.project_names.iter().map(String::as_str))
        .or_else(|| nearest(simple, context.library.keys().map(String::as_str)));
    let Some(close) = close else {
        return explained;
    };
    let mut explained = explained.hint(format!("Did you mean {}?", code(close)));
    // Offered only where the diagnostic covers exactly the name as written.
    if let Some(text) = text {
        let start = offset(text, &d["range"]["start"]);
        let end = offset(text, &d["range"]["end"]).max(start);
        if &text[start..end] == name {
            let replacement = format!("{}{close}", &name[..name.len() - simple.len()]);
            explained.fix = Some(json!({
                "title": format!("Change to {}", code(&replacement)),
                "edits": [{"uri": d["uri"], "range": d["range"], "newText": replacement}],
            }));
        }
    }
    explained
}

// Library types every element of a kind specializes, and what the modeller
// calls that kind. A name they declare is one every such element already has.
const EVERY_KIND: [(&str, &str); 4] = [
    ("StateAction", "state"),
    ("Action", "action"),
    ("Part", "part"),
    ("Item", "item"),
];

/// A name that an inherited member already has. `bases` are the types it
/// comes from, the modeller's own before the library's.
fn reserved(name: &str, bases: &[&str]) -> Explained {
    let kind = bases.iter().find_map(|base| {
        EVERY_KIND
            .iter()
            .find(|(every, _)| every == base)
            .map(|(_, kind)| *kind)
    });
    if let Some(kind) = kind {
        return Explained::new(format!(
            "{} is a name every {kind} already has.",
            code(name)
        ))
        .hint(format!(
            "Choose another name, such as {}.",
            code(&format!("{name}Up"))
        ));
    }
    let listed: Vec<String> = bases.iter().map(|base| code(base)).collect();
    Explained::new(format!(
        "{} is already the name of a member inherited from {}.",
        code(name),
        listed.join(" and ")
    ))
    .hint(format!(
        "Choose another name, or write {} to replace the inherited one.",
        code(&format!("redefines {name}"))
    ))
}

/// The name and the bases in this language's own rule message, "Duplicate of
/// inherited member name 'x' from P, Q". The rule shares its code with three
/// other messages, so its wording is what tells them apart.
fn inherited_duplicate(message: &str) -> Option<(&str, Vec<&str>)> {
    const OPENING: &str = "Duplicate of inherited member name '";
    let rest = &message[message.find(OPENING)? + OPENING.len()..];
    let (name, bases) = rest.rsplit_once("' from ")?;
    (!name.is_empty() && !bases.is_empty()).then(|| (name, bases.split(", ").collect()))
}

/// `message` without an element address in front of it:
/// "file:///workspace/model.sysml#25.type: …" names an element by address.
fn without_address(message: &str) -> &str {
    let Some((address, rest)) = message.split_once(": ") else {
        return message;
    };
    let Some((resource, element)) = address.rsplit_once('#') else {
        return message;
    };
    let (index, feature) = element.split_once('.').unwrap_or((element, "a"));
    let word = |text: &str| {
        !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    if resource.is_empty()
        || address.contains(char::is_whitespace)
        || index.is_empty()
        || !index.chars().all(|c| c.is_ascii_digit())
        || !word(feature)
    {
        return message;
    }
    rest.trim_start()
}

/// The length of the comment or string that starts `rest`, if one does.
fn quiet_span(rest: &str) -> Option<usize> {
    if let Some(comment) = rest.strip_prefix("/*") {
        return comment.find("*/").map(|end| end + 4);
    }
    if rest.starts_with("//") {
        return Some(rest.find('\n').unwrap_or(rest.len()));
    }
    let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let mut chars = rest.char_indices().skip(1);
    while let Some((at, c)) = chars.next() {
        match c {
            '\n' => return None,
            '\\' => {
                // An escape takes the next character, which must be on this line.
                chars.next().filter(|(_, next)| *next != '\n')?;
            }
            c if c == quote => return Some(at + c.len_utf8()),
            _ => {}
        }
    }
    None
}

/// `text` with comments and strings blanked, byte offsets unchanged.
fn code_only(text: &str) -> String {
    let mut bare = String::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let Some(length) = quiet_span(rest) else {
            let Some(c) = rest.chars().next() else { break };
            bare.push(c);
            at += c.len_utf8();
            continue;
        };
        for c in rest[..length].chars() {
            if c == '\n' {
                bare.push('\n');
            } else {
                bare.extend(std::iter::repeat_n(' ', c.len_utf8()));
            }
        }
        at += length;
    }
    bare
}

/// The byte offset of a `{"line", "character"}` position, whose character
/// counts UTF-16 code units as the editor protocol does.
fn offset(text: &str, position: &Value) -> usize {
    let line = position["line"].as_u64().unwrap_or(0);
    let character = position["character"].as_u64().unwrap_or(0) as usize;
    let mut start = 0;
    for _ in 0..line {
        match text[start..].find('\n') {
            Some(next) => start += next + 1,
            None => return text.len(),
        }
    }
    let mut units = 0;
    for (at, c) in text[start..].char_indices() {
        if units >= character || c == '\n' {
            return start + at;
        }
        units += c.len_utf16();
    }
    text.len()
}

/// Edits needed to turn `a` into `b`, or more than `limit`.
fn distance(a: &str, b: &str, limit: usize) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > limit {
        return limit + 1;
    }
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i];
        let mut least = i;
        for j in 1..=b.len() {
            let cell = (previous[j] + 1)
                .min(row[j - 1] + 1)
                .min(previous[j - 1] + usize::from(a[i - 1] != b[j - 1]));
            row.push(cell);
            least = least.min(cell);
        }
        if least > limit {
            return limit + 1;
        }
        previous = row;
    }
    previous[b.len()]
}

/// The name in `names` closest to `name`, when one is close enough to be a
/// likely misspelling.
pub(crate) fn nearest<'a>(name: &str, names: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let limit = if name.chars().count() <= 4 { 1 } else { 2 };
    let lower = name.to_lowercase();
    let mut best = None;
    let mut best_distance = limit + 1;
    let mut best_exact = usize::MAX;
    for candidate in names {
        if candidate == name {
            continue;
        }
        let found = distance(&lower, &candidate.to_lowercase(), limit);
        if found > best_distance || found > limit {
            continue;
        }
        // Among equally close names, the one that also matches in case wins:
        // `Whel` is `Wheel` before it is `when`.
        let exact = distance(name, candidate, name.len() + candidate.len());
        if found < best_distance || exact < best_exact {
            (best, best_distance, best_exact) = (Some(candidate), found, exact);
        }
    }
    best
}

/// Names a source declares with `def` or `package`, read from its text. A
/// source with a syntax error is not in the model, and that is when its names
/// are needed to explain what else went wrong.
pub(crate) fn declared_names(text: &str, names: &mut BTreeSet<String>) {
    let bare = code_only(text);
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut declares = false;
    let mut rest = bare.as_str();
    while let Some(start) = rest.find(word) {
        // Only white space may separate the keyword from the name.
        declares &= rest[..start].chars().all(char::is_whitespace);
        let end = rest[start..]
            .find(|c: char| !word(c))
            .map_or(rest.len(), |length| start + length);
        let token = &rest[start..end];
        if declares && !token.starts_with(|c: char| c.is_ascii_digit()) {
            names.insert(token.to_owned());
        }
        declares = token == "def" || token == "package";
        rest = &rest[end..];
    }
}

/// Standard library names and the top-level packages that declare each, from
/// the library's named elements (`{"id", "name", "class", "parent"}`). A
/// top-level package is a name too, one that no package declares.
pub(crate) fn library_homes(nodes: &[Value]) -> BTreeMap<String, Vec<String>> {
    let by_id: BTreeMap<&str, &Value> = nodes
        .iter()
        .filter_map(|node| Some((node["id"].as_str()?, node)))
        .collect();
    let package =
        |node: &Value| matches!(node["class"].as_str(), Some("Package" | "LibraryPackage"));
    let mut homes = BTreeMap::<String, Vec<String>>::new();
    for node in nodes {
        let Some(name) = node["name"].as_str().filter(|name| !name.is_empty()) else {
            continue;
        };
        let Some(owner) = node["parent"].as_str().and_then(|id| by_id.get(id)) else {
            if node["parent"].is_null() && package(node) {
                homes.entry(name.to_owned()).or_default();
            }
            continue;
        };
        // Only members of top-level packages: those are importable by one name.
        let Some(home) = owner["name"].as_str().filter(|home| !home.is_empty()) else {
            continue;
        };
        if !package(owner) || !owner["parent"].is_null() {
            continue;
        }
        let list = homes.entry(name.to_owned()).or_default();
        if !list.iter().any(|known| known == home) {
            list.push(home.to_owned());
        }
    }
    homes
}

#[cfg(test)]
mod tests {
    use super::*;

    const URI: &str = "file:///workspace/model.sysml";

    fn at(message: &str, range: [u64; 4], more: Value) -> Value {
        let mut diagnostic = json!({
            "uri": URI, "message": message, "phase": "parse", "severity": "error",
            "range": {"start": {"line": range[0], "character": range[1]},
                      "end": {"line": range[2], "character": range[3]}},
        });
        for (key, value) in more.as_object().into_iter().flatten() {
            diagnostic[key] = value.clone();
        }
        diagnostic
    }
    fn syntax_at(range: [u64; 4]) -> Value {
        at(
            "No viable predicted alternative",
            range,
            json!({"code": "Syntax"}),
        )
    }
    fn link(name: &str, feature: &str, candidates: Value) -> Value {
        at(
            &format!("{URI}#7.{feature}: no element named '{name}'"),
            [0, 0, 0, 0],
            json!({"phase": "link", "code": "Unresolved", "feature": feature,
                   "name": name, "candidates": candidates}),
        )
    }
    fn library() -> BTreeMap<String, Vec<String>> {
        BTreeMap::from([
            ("Real".to_owned(), vec!["ScalarValues".to_owned()]),
            ("ScalarValues".to_owned(), vec![]),
            (
                "mass".to_owned(),
                vec!["ISQBase".to_owned(), "SI".to_owned()],
            ),
        ])
    }
    /// One diagnostic, explained with this source text and these project names.
    fn explained(diagnostic: Value, text: Option<&str>, names: &[&str]) -> Value {
        let mut all = [diagnostic];
        explain_all(&mut all, text, names);
        let [one] = all;
        one
    }
    fn explain_all(diagnostics: &mut [Value], text: Option<&str>, names: &[&str]) {
        let sources: BTreeMap<String, String> = text
            .map(|text| (URI.to_owned(), text.to_owned()))
            .into_iter()
            .collect();
        let project_names = names.iter().map(|name| (*name).to_owned()).collect();
        let library = library();
        explain(
            diagnostics,
            &Context {
                sources: &sources,
                project_names: &project_names,
                library: &library,
            },
        );
    }

    #[test]
    fn a_missing_closing_brace_is_named_with_the_counts() {
        let text = "package P {\n  part def A {\n  part def B;\n}\n";
        assert_eq!(
            explained(syntax_at([4, 0, 4, 0]), Some(text), &[])["explanation"],
            json!({"message": "The file ends before the model is complete.",
                   "hint": "A closing `}` is missing: the file has 2 `{` and 1 `}`."})
        );
    }

    #[test]
    fn braces_in_comments_and_strings_are_not_counted() {
        let text = "package P {\n  doc /* { */\n  part def A; // {\n  attribute a = \"{\";\n";
        let hint = explained(syntax_at([4, 0, 4, 0]), Some(text), &[])["explanation"]["hint"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        assert!(hint.contains("has 1 `{` and 0 `}`"), "{hint}");
    }

    #[test]
    fn one_closing_brace_too_many_is_named() {
        let text = "package P {\n  part def A;\n}\n}\n";
        let trailing = at(
            "Unexpected trailing input",
            [3, 0, 3, 1],
            json!({"code": "TrailingInput"}),
        );
        let explanation = &explained(trailing, Some(text), &[])["explanation"];
        assert_eq!(explanation["message"], "This `}` closes nothing.");
        assert!(
            explanation["hint"]
                .as_str()
                .is_some_and(|hint| hint.contains("2 `}` and 1 `{`")),
            "{explanation}"
        );
    }

    #[test]
    fn a_missing_semicolon_points_at_the_line_before() {
        let text = "package P {\n  part def A\n  part def B;\n}\n";
        assert_eq!(
            explained(syntax_at([2, 2, 2, 6]), Some(text), &[])["explanation"],
            json!({"message": "SysML does not expect `part` here.",
                   "hint": "The line before looks unfinished. It may be missing its `;`."})
        );
    }

    #[test]
    fn a_misspelt_keyword_points_at_the_word_before() {
        let text = "package P {\n  parrt def A;\n}\n";
        assert_eq!(
            explained(syntax_at([1, 8, 1, 11]), Some(text), &[])["explanation"],
            json!({"message": "SysML does not expect `def` here.",
                   "hint": "Check the word just before it."})
        );
    }

    #[test]
    fn a_syntax_error_reads_plainly_without_the_source_and_names_its_language() {
        assert_eq!(
            explained(syntax_at([1, 8, 1, 11]), None, &[])["explanation"],
            json!({"message": "This is not valid SysML here."})
        );
        let mut kerml = syntax_at([1, 8, 1, 11]);
        kerml["uri"] = "file:///workspace/types.KERML".into();
        assert_eq!(
            explained(kerml, None, &[])["explanation"]["message"],
            "This is not valid KerML here."
        );
    }

    #[test]
    fn positions_count_utf16_units_as_the_editor_does() {
        // "😀" is two UTF-16 units and four bytes.
        let text = "/*😀*/ parrt def A;";
        assert_eq!(
            explained(syntax_at([0, 13, 0, 16]), Some(text), &[])["explanation"]["message"],
            "SysML does not expect `def` here."
        );
    }

    #[test]
    fn another_parse_problem_keeps_the_engine_s_wording() {
        assert_eq!(
            explained(at("Expected '}'", [0, 0, 0, 1], json!({})), Some("x"), &[])["explanation"],
            json!({"message": "Expected '}'"})
        );
    }

    #[test]
    fn an_unknown_type_suggests_the_close_name_and_offers_the_change() {
        let text = "part w : A::Whel;";
        let mut diagnostic = link("A::Whel", "type", json!(0));
        diagnostic["range"] = json!({"start": {"line": 0, "character": 9},
                                     "end": {"line": 0, "character": 16}});
        let result = explained(diagnostic.clone(), Some(text), &["Wheel", "Engine"]);
        assert_eq!(
            result["explanation"],
            json!({"message": "`A::Whel` is not a known type here.",
                   "hint": "Did you mean `Wheel`?"})
        );
        assert_eq!(
            result["fixes"],
            json!([{"title": "Change to `A::Wheel`",
                    "edits": [{"uri": URI, "range": diagnostic["range"], "newText": "A::Wheel"}]}])
        );
        assert!(result.get("follows").is_none());
        // Where the diagnostic does not cover exactly the name, no change is offered.
        let elsewhere = explained(link("Whel", "type", json!(0)), Some(text), &["Wheel"]);
        assert_eq!(elsewhere["explanation"]["hint"], "Did you mean `Wheel`?");
        assert!(elsewhere.get("fixes").is_none());
    }

    #[test]
    fn a_standard_library_name_says_which_import_to_add() {
        let real = explained(link("Real", "type", json!(0)), None, &["Wheel"]);
        assert_eq!(
            real["explanation"]["message"],
            "`Real` is not a known type here."
        );
        assert_eq!(
            real["explanation"]["hint"],
            "`Real` is in the standard library package ScalarValues. Add `private import ScalarValues::*;` to the package that uses it."
        );
        let mass = explained(link("mass", "type", json!(0)), None, &[]);
        assert!(
            mass["explanation"]["hint"].as_str().is_some_and(
                |hint| hint.contains("more than one standard library package (ISQBase, SI)")
            ),
            "{mass}"
        );
    }

    #[test]
    fn an_unknown_import_and_other_references_read_plainly() {
        assert_eq!(
            explained(
                link("ScalarValue", "importedNamespace", json!(0)),
                None,
                &[]
            )["explanation"],
            json!({"message": "There is no package named `ScalarValue` to import.",
                   "hint": "Did you mean `ScalarValues`?"})
        );
        assert_eq!(
            explained(link("Nope", "superclassifier", json!(0)), None, &[])["explanation"],
            json!({"message": "Nothing named `Nope` is known here."})
        );
        assert_eq!(
            explained(link("Nope", "importedMembership", json!(0)), None, &[])["explanation"],
            json!({"message": "There is nothing named `Nope` to import."})
        );
    }

    #[test]
    fn a_name_the_project_declares_is_not_given_another() {
        assert_eq!(
            explained(link("P::Wheel", "type", json!(0)), None, &["Wheel"])["explanation"]["hint"],
            "`Wheel` is declared in this project, but not where this name looks for it. Check the package written in front of it, or add an import."
        );
        // With a syntax error elsewhere, the name is only waiting for its source.
        let mut both = [syntax_at([0, 0, 0, 1]), link("Wheel", "type", json!(0))];
        explain_all(&mut both, None, &["Wheel"]);
        assert_eq!(
            both[1]["explanation"]["hint"],
            "`Wheel` is declared in this project. This should clear once the syntax problem above is fixed."
        );
    }

    #[test]
    fn an_ambiguous_name_a_failed_lookup_and_an_unknown_message() {
        assert_eq!(
            explained(link("X", "type", json!(2)), None, &[])["explanation"],
            json!({"message": "`X` could mean 2 different elements here.",
                   "hint": "Write its package in front, as in `Package::X`."})
        );
        let pending = explained(link("X", "type", Value::Null), None, &[]);
        assert_eq!(
            pending["explanation"],
            json!({"message": "`X` cannot be looked up until a name it depends on is resolved.",
                   "hint": "Fix the other problems first. This one usually clears with them."})
        );
        assert_eq!(pending["follows"], true);
        let other = at(
            &format!("{URI}#9.type: something new"),
            [0, 0, 0, 1],
            json!({"phase": "link"}),
        );
        assert_eq!(
            explained(other, None, &[])["explanation"],
            json!({"message": "something new"})
        );
        // A sentence that only looks like an address is left alone.
        assert_eq!(without_address("Note: see a#b"), "Note: see a#b");
        assert_eq!(without_address("a.sysml#12: gone"), "gone");
    }

    #[test]
    fn a_name_reported_again_by_validation_follows_its_first_report() {
        let again = at(
            &format!("{URI}#7.type: unresolved reference 'Whel'"),
            [0, 0, 0, 0],
            json!({"phase": "validate", "code": "Unresolved", "feature": "type", "name": "Whel"}),
        );
        let mut both = [link("Whel", "type", json!(0)), again.clone()];
        explain_all(&mut both, None, &["Wheel"]);
        assert!(both[0].get("follows").is_none());
        assert_eq!(both[1]["follows"], true);
        assert_eq!(
            both[1]["explanation"]["message"],
            "`Whel` is not a known type here."
        );
        // On its own it is the report, and does not follow anything.
        assert!(explained(again, None, &[]).get("follows").is_none());
    }

    #[test]
    fn a_name_every_element_of_a_kind_has_is_reserved() {
        let rule = |bases: &str| {
            at(
                &format!("Duplicate of inherited member name 'start' from {bases}"),
                [0, 0, 0, 1],
                json!({"phase": "check", "severity": "warning",
                       "code": "validateNamespaceDistinguishablity"}),
            )
        };
        assert_eq!(
            explained(rule("Mine, Action"), None, &[])["explanation"],
            json!({"message": "`start` is a name every action already has.",
                   "hint": "Choose another name, such as `startUp`."})
        );
        assert_eq!(
            explained(rule("Mine, Other"), None, &[])["explanation"],
            json!({"message": "`start` is already the name of a member inherited from `Mine` and `Other`.",
                   "hint": "Choose another name, or write `redefines start` to replace the inherited one."})
        );
    }

    #[test]
    fn nearest_only_offers_a_likely_misspelling() {
        let pick = |name, names: &[&'static str]| nearest(name, names.iter().copied());
        assert_eq!(pick("Whel", &["Wheel", "Engine"]), Some("Wheel"));
        assert_eq!(pick("Car", &["Cat", "Engine"]), Some("Cat"));
        assert_eq!(pick("Rover", &["Engine", "Wheel"]), None);
        assert_eq!(pick("Wheel", &["Wheel"]), None);
        // Equally close names: the one that matches in case wins, in either order.
        assert_eq!(pick("Whel", &["when", "Wheel"]), Some("Wheel"));
        assert_eq!(pick("Whel", &["Wheel", "when"]), Some("Wheel"));
    }

    #[test]
    fn library_homes_are_the_top_level_packages_that_declare_a_name() {
        let homes = library_homes(&[
            json!({"id": "1", "name": "ScalarValues", "class": "LibraryPackage", "parent": null}),
            json!({"id": "2", "name": "Real", "class": "DataType", "parent": "1"}),
            json!({"id": "3", "name": "Inner", "class": "Package", "parent": "1"}),
            json!({"id": "4", "name": "Deep", "class": "DataType", "parent": "3"}),
            json!({"id": "5", "name": "feature", "class": "Feature", "parent": "2"}),
        ]);
        assert_eq!(homes.get("Real"), Some(&vec!["ScalarValues".to_owned()]));
        // The package itself can be suggested, and has no import to add.
        assert_eq!(homes.get("ScalarValues"), Some(&vec![]));
        assert_eq!(homes.get("Deep"), None);
        assert_eq!(homes.get("feature"), None);
    }

    #[test]
    fn declared_names_are_read_from_code_not_from_comments() {
        let mut names = BTreeSet::new();
        declared_names(
            "package Rover { part def Wheel; /* part def Ghost; */ part def\n  Axle { } part w : Wheel; doc def; }",
            &mut names,
        );
        assert_eq!(
            names.into_iter().collect::<Vec<_>>(),
            ["Axle", "Rover", "Wheel"]
        );
    }
}
