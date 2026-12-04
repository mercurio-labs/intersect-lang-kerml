//! `intersect eval`: the command line asks the host to evaluate typed text,
//! or every expression of the project, and prints what it answers.
use super::{
    Options,
    client::{self, Analysed},
};
use serde_json::{Value, json};

/// What `--expr` prints in place of a file name.
const TYPED: &str = "<expression>";

pub(super) fn run(options: &Options) -> Result<bool, String> {
    let mut project = client::analysed(options)?;
    if !project.printed(options.json) {
        return Ok(false);
    }
    // The command line evaluates as it always has: in the mode asked for,
    // with the evaluator's own limits and every value returned.
    let settings = || {
        let mut settings = json!({"mode": options.mode, "budget": "full",
            "gated": options.gated, "trace": options.trace});
        if let Some(target) = &options.target {
            settings["target"] = json!(target);
        }
        settings
    };
    if let Some(text) = &options.expression {
        let mut params = settings();
        params["text"] = json!(text);
        let answer = project.ask("evaluation/expression", params)?;
        return typed(options, &project, answer);
    }
    let (mut sites, mut failed) = (0usize, 0usize);
    for uri in project.resources.clone() {
        let mut params = settings();
        params["uri"] = json!(uri);
        let mut answered = project.ask("evaluation/evaluate", params)?;
        let results = answered["results"].as_array_mut().map(std::mem::take);
        for answer in results.into_iter().flatten() {
            sites += 1;
            if raised(&answer) {
                failed += 1;
            }
            print_site(options, &project, answer);
        }
    }
    // Every site is reported; an evaluator error at one site does not hide
    // the others, but still makes the command fail (exit status 2).
    if failed > 0 {
        return Err(format!(
            "{failed} of {sites} site(s) raised an evaluation error"
        ));
    }
    Ok(true)
}

/// Whether the evaluator stopped with an error, a limit included.
fn raised(answer: &Value) -> bool {
    matches!(answer["status"].as_str(), Some("error" | "budget-exceeded"))
}

fn messages(answer: &Value) -> Vec<&str> {
    answer["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// The values as text, or the error, with the reasons when asked for.
fn values(options: &Options, answer: &Value) -> String {
    if raised(answer) {
        return format!("(error: {})", messages(answer).join("; "));
    }
    let mut text = answer["text"].as_str().unwrap_or_default().to_owned();
    let reasons = messages(answer);
    if options.explain && !reasons.is_empty() {
        text.push_str(&format!(" [why: {}]", reasons.join("; ")));
    }
    text
}

/// Print the trace on stderr and take it out of the answer: as the host's
/// text, or with `--json` one event a line with the file it happened in.
fn print_trace(options: &Options, project: &Analysed, answer: &mut Value) {
    let trace = answer["trace"].take();
    if let Some(answer) = answer.as_object_mut() {
        answer.remove("trace");
    }
    if !options.json {
        if let Some(text) = trace["text"].as_str() {
            eprintln!("{text}");
        }
        return;
    }
    for event in trace["events"].as_array().into_iter().flatten() {
        let mut event = event.clone();
        let file = match event["location"]["uri"].as_str() {
            Some(uri) => project.place(uri),
            None => TYPED.into(),
        };
        if let Some((line, column)) = client::line_column(&event["location"]["range"]) {
            event["location"]["file"] = json!(file);
            event["location"]["line"] = json!(line);
            event["location"]["column"] = json!(column);
        }
        eprintln!("{event}");
    }
}

/// One site of `--all`: the host's answer with the place added, or a line
/// that says where the expression is, whose it is and what it came to.
fn print_site(options: &Options, project: &Analysed, mut answer: Value) {
    print_trace(options, project, &mut answer);
    let site = &answer["site"];
    let place = site["uri"].as_str().and_then(|uri| {
        // Show the file as the user named it.
        let file = project.place(uri).replace('\\', "/");
        let (line, column) = client::line_column(&site["range"])?;
        Some((file, line, column))
    });
    if options.json {
        if let Some((file, line, column)) = place {
            answer["site"]["file"] = json!(file);
            answer["site"]["line"] = json!(line);
            answer["site"]["column"] = json!(column);
        }
        println!("{answer}");
        return;
    }
    let at = place
        .map(|(file, line, column)| format!("{file}:{line}:{column} "))
        .unwrap_or_default();
    let kind = match site["kind"].as_str() {
        Some("result-expression") => " [result]",
        Some("multiplicity-bound") => " [multiplicity]",
        _ => "",
    };
    println!(
        "{at}{}{kind} = {}",
        site["label"].as_str().unwrap_or_default(),
        values(options, &answer)
    );
}

/// The answer about typed text: its problems, then its values. False when
/// the text could not be read.
fn typed(options: &Options, project: &Analysed, mut answer: Value) -> Result<bool, String> {
    for problem in answer["problems"].as_array().into_iter().flatten() {
        let position = client::line_column(&problem["range"]);
        if options.json {
            let mut line = problem.clone();
            if let Some((row, column)) = position {
                line["file"] = json!(TYPED);
                line["line"] = json!(row);
                line["column"] = json!(column);
            }
            println!("{line}");
            continue;
        }
        let text = |field: &str| problem[field].as_str().unwrap_or_default();
        let at = position
            .map(|(row, column)| format!("{TYPED}:{row}:{column}: "))
            .unwrap_or_default();
        let hint = problem["hint"]
            .as_str()
            .map(|hint| format!(". {hint}"))
            .unwrap_or_default();
        let code = problem["code"]
            .as_str()
            .map(|code| format!(" ({code})"))
            .unwrap_or_default();
        println!(
            "{at}{}[{}]: {}{hint}{code}",
            text("severity"),
            text("phase"),
            text("message")
        );
    }
    if answer["status"] == "invalid" {
        return Ok(false);
    }
    print_trace(options, project, &mut answer);
    if raised(&answer) {
        return Err(messages(&answer).join("; "));
    }
    if options.json {
        println!("{answer}");
    } else {
        println!("{}", values(options, &answer));
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(words: &str) -> Options {
        let words: Vec<String> = words.split_whitespace().map(str::to_owned).collect();
        super::super::options(&words).unwrap()
    }

    #[test]
    fn values_are_the_host_s_text_with_reasons_when_asked() {
        let plain = options("eval --pack p --all a.sysml");
        let explained = options("eval --pack p --all --explain a.sysml");
        let partial = json!({"status": "partial", "text": "LiteralInteger 1, (unevaluated)",
            "messages": ["x has no value", "y has no value"]});
        assert_eq!(values(&plain, &partial), "LiteralInteger 1, (unevaluated)");
        assert_eq!(
            values(&explained, &partial),
            "LiteralInteger 1, (unevaluated) [why: x has no value; y has no value]"
        );
        let whole = json!({"status": "values", "text": "LiteralInteger 3", "messages": []});
        assert_eq!(values(&explained, &whole), "LiteralInteger 3");
        // An evaluator error is said in place of the values, and counted.
        for status in ["error", "budget-exceeded"] {
            let stopped = json!({"status": status, "messages": ["evaluation depth limit exceeded: 256"],
                "outcome": null});
            assert!(raised(&stopped));
            assert_eq!(
                values(&plain, &stopped),
                "(error: evaluation depth limit exceeded: 256)"
            );
        }
        assert!(!raised(&partial));
    }
}
