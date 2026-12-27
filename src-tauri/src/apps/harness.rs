//! DeepSeek Harness keeps its MCP servers in a YAML list of patches. Ours is one item per browser, between two
//! comment lines, so that the rest of the file is never rewritten.

use super::{is_ours, replace_settings};
use serde_json::{Value, json};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

const BEGIN: &str = "# TabKoala Manager: browser ";
const END: &str = "# TabKoala Manager: end";

fn read(file: &Path) -> Result<String, String> {
    match fs::read_to_string(file) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(format!("{} cannot be read ({error}).", file.display())),
    }
}

/// Splits the file into the text that is not ours and our items, each with the id of its browser.
fn split(text: &str) -> (String, Vec<(&str, String)>) {
    let mut rest = String::new();
    let mut items: Vec<(&str, String)> = vec![];
    let mut ours = false;
    for line in text.split_inclusive('\n') {
        if let Some(id) = line.trim_end().strip_prefix(BEGIN) {
            items.push((id, String::new()));
            ours = true;
        }
        match items.last_mut().filter(|_| ours) {
            Some((_, item)) => item.push_str(line),
            None => rest.push_str(line),
        }
        ours = ours && line.trim_end() != END;
    }
    (rest, items)
}

/// The value of a line of an item, which this module wrote as JSON.
fn value(item: &str, key: &str) -> Option<Value> {
    let text = item
        .lines()
        .find_map(|line| line.trim().strip_prefix(key))?;
    serde_json::from_str(text).ok()
}

pub fn entries(file: &Path) -> Result<Vec<(String, Value)>, String> {
    let text = read(file)?;
    let entry = |item: &str| {
        let name = value(item, "serverName: ")?.as_str()?.to_string();
        let entry = json!({ "command": value(item, "command: ")?, "args": value(item, "args: ")? });
        Some((name, entry))
    };
    Ok(split(&text)
        .1
        .iter()
        .filter_map(|(_, item)| entry(item))
        .collect())
}

/// Where only comments are left, the app would not start, so an empty list stays.
fn write(file: &Path, rest: &str, items: &[(&str, String)]) -> Result<(), String> {
    let mut text = rest.to_string();
    // "[]" is an empty list, which items cannot follow.
    if !items.is_empty() {
        text = text
            .split_inclusive('\n')
            .filter(|line| line.trim() != "[]")
            .collect();
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    items.iter().for_each(|(_, item)| text.push_str(item));
    let empty = |line: &str| line.trim().is_empty() || line.trim_start().starts_with('#');
    if items.is_empty() && text.lines().all(empty) {
        text.push_str("[]\n");
    }
    replace_settings(file, text.as_bytes())
}

/// Items can be added only to a list that is written one item a line.
fn check(file: &Path, rest: &str) -> Result<(), String> {
    let first = rest
        .lines()
        .find(|line| !line.trim().is_empty() && !line.starts_with('#') && *line != "---");
    match first {
        Some(line) if line.trim() != "[]" && !line.starts_with('-') => Err(format!(
            "{} does not have the expected form, so it was left as it is.",
            file.display()
        )),
        _ => Ok(()),
    }
}

pub fn connect(
    file: &Path,
    browser: &str,
    name: &str,
    program: &str,
    args: &[&str],
) -> Result<(), String> {
    let text = read(file)?;
    let (rest, mut items) = split(&text);
    check(file, &rest)?;
    // JSON strings and lists are YAML too.
    let (name, program, args) = (json!(name), json!(program), json!(args));
    let item = [
        format!("{BEGIN}{browser}"),
        "- insert:".into(),
        format!("    - id: tabkoala-{browser}"),
        "      name: '@deepseek-ai/dsh-mcp-client'".into(),
        "      config:".into(),
        format!("        serverName: {name}"),
        "        transport: stdio".into(),
        format!("        command: {program}"),
        format!("        args: {args}"),
        format!("{END}\n"),
    ]
    .join("\n");
    items.retain(|(id, _)| *id != browser);
    items.push((browser, item));
    write(file, &rest, &items)
}

pub fn disconnect(file: &Path, browser: &str) -> Result<(), String> {
    let text = read(file)?;
    let (rest, mut items) = split(&text);
    let before = items.len();
    items.retain(|(id, item)| {
        *id != browser && !value(item, "args: ").is_some_and(|args| is_ours(&args, browser))
    });
    if items.len() == before {
        return Ok(());
    }
    write(file, &rest, &items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browsers::tests::Folder;

    #[test]
    fn adds_and_removes_only_its_own_items() {
        let folder = Folder::new();
        let file = folder.0.join("cordis.patch.yml");
        let theirs = "# mine\n- id: ui\n  config:\n    on: !!js 1 > 0\n";
        fs::write(&file, theirs).unwrap();
        let add =
            |id: &str, name: &str| connect(&file, id, name, "/a b/app", &["mcp", "--browser", id]);
        add("a1", "tabkoala-shop").unwrap();
        add("b2", "tabkoala-blog").unwrap();
        add("a1", "tabkoala-shop").unwrap();
        let names: Vec<_> = entries(&file)
            .unwrap()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, ["tabkoala-blog", "tabkoala-shop"]);
        assert!(read(&file).unwrap().contains(r#"command: "/a b/app""#));
        disconnect(&file, "a1").unwrap();
        disconnect(&file, "b2").unwrap();
        assert_eq!(read(&file).unwrap(), theirs);

        fs::write(&file, "# nothing\n[]\n").unwrap();
        add("a1", "tabkoala-shop").unwrap();
        assert!(!read(&file).unwrap().contains("[]"));
        disconnect(&file, "a1").unwrap();
        assert_eq!(read(&file).unwrap(), "# nothing\n[]\n");

        fs::write(&file, "key: value\n").unwrap();
        assert!(add("a1", "tabkoala-shop").is_err());
        assert_eq!(read(&file).unwrap(), "key: value\n");
    }
}
