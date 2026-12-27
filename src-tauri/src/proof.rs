//! What an agent did in a browser: the tools it used, the addresses it was at and a screenshot at the end. Connect
//! mode records it from what passes through, so the agent writes none of it, and no typed text is kept.

use crate::browsers::write_private;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::Url;

const AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const SIZE: u64 = 200 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub struct Step {
    /// Milliseconds since 1970.
    pub time: u64,
    pub tool: String,
    /// Where the browser was after the step, without query and fragment. Empty if the reply did not say.
    pub address: String,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Record {
    /// Also the file name, with the id of the process.
    #[serde(default)]
    pub name: String,
    pub started: u64,
    /// False if the agent ended without saying that it had finished.
    pub finished: bool,
    pub steps: Vec<Step>,
}

/// The record of one agent in one browser.
pub struct Recorder {
    folder: PathBuf,
    record: Record,
    /// The steps that wait for their reply, by the id of the request.
    waiting: HashMap<String, usize>,
    /// The address of the last reply, as it was, to find the tab to take the picture of.
    pub last: String,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// An address without the parts that often carry secrets. Of other addresses than web pages only the kind is kept.
fn address(url: &str) -> String {
    let Ok(mut url) = Url::parse(url) else {
        return String::new();
    };
    if !matches!(url.scheme(), "http" | "https") {
        return format!("{}:", url.scheme());
    }
    url.set_query(None);
    url.set_fragment(None);
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.into()
}

impl Recorder {
    /// `folder` is where the records of this browser go.
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            record: Record::default(),
            waiting: HashMap::new(),
            last: String::new(),
        }
    }

    pub fn call(&mut self, id: &Value, tool: &str) {
        let time = now();
        if self.record.steps.is_empty() {
            self.record.started = time;
            self.record.name = format!("{time}-{}", std::process::id());
        }
        self.waiting.insert(id.to_string(), self.record.steps.len());
        self.record.steps.push(Step {
            time,
            tool: tool.into(),
            address: String::new(),
        });
        self.save();
    }

    /// Reads where the browser is from a reply of the server.
    pub fn reply(&mut self, line: &str) {
        if self.waiting.is_empty() {
            return;
        }
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let Some(at) = self.waiting.remove(&message["id"].to_string()) else {
            return;
        };
        let url = message["result"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part["text"].as_str())
            .flat_map(str::lines)
            .find_map(|line| line.strip_prefix("- Page URL: "));
        if let (Some(url), Some(step)) = (url, self.record.steps.get_mut(at)) {
            self.last = url.into();
            step.address = address(url);
            self.save();
        }
    }

    /// Ends the record, so that the next step begins a new one. False if there was no step.
    pub fn finish(&mut self, picture: Option<String>) -> bool {
        if self.record.steps.is_empty() {
            return false;
        }
        self.record.finished = true;
        if let Some(picture) = picture {
            let file = self.folder.join(format!("{}.shot", self.record.name));
            if let Err(problem) = write_private(&file, picture.as_bytes()) {
                eprintln!("{problem}");
            }
        }
        self.save();
        self.record = Record::default();
        self.waiting.clear();
        if let Some(all) = self.folder.parent() {
            prune(all, AGE, SIZE);
        }
        true
    }

    /// Saved after each step, so that the record is there however the session ends.
    fn save(&self) {
        let file = self.folder.join(format!("{}.json", self.record.name));
        let saved = serde_json::to_vec(&self.record)
            .map_err(|error| error.to_string())
            .and_then(|text| write_private(&file, &text));
        if let Err(problem) = saved {
            eprintln!("{problem}");
        }
    }
}

/// The folder of all records, and of those of one browser. The ids come from a window, so they are checked.
pub fn folder(data: &Path, browser: &str) -> Result<PathBuf, String> {
    if browser.is_empty() || !browser.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("This browser id is not valid.".into());
    }
    Ok(data.join("proof").join(browser))
}

fn file(data: &Path, browser: &str, name: &str, kind: &str) -> Result<PathBuf, String> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_digit() || c == '-') {
        return Err("This record does not exist.".into());
    }
    Ok(folder(data, browser)?.join(format!("{name}.{kind}")))
}

/// The records of a browser, the newest first.
pub fn list(data: &Path, browser: &str) -> Result<Vec<Record>, String> {
    let mut records: Vec<Record> = fs::read_dir(folder(data, browser)?)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|kind| kind == "json"))
        .filter_map(|entry| serde_json::from_slice(&fs::read(entry.path()).ok()?).ok())
        .collect();
    records.sort_by_key(|record| std::cmp::Reverse(record.started));
    Ok(records)
}

/// The screenshot of a record, as base64 text of a JPEG.
pub fn picture(data: &Path, browser: &str, name: &str) -> Result<Option<String>, String> {
    Ok(fs::read_to_string(file(data, browser, name, "shot")?).ok())
}

/// Deletes one record, or all of a browser.
pub fn delete(data: &Path, browser: &str, name: Option<&str>) -> Result<(), String> {
    let deleted = match name {
        None => fs::remove_dir_all(folder(data, browser)?),
        Some(name) => {
            let _ = fs::remove_file(file(data, browser, name, "shot")?);
            fs::remove_file(file(data, browser, name, "json")?)
        }
    };
    match deleted {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("The record could not be deleted: {error}"))
        }
        _ => Ok(()),
    }
}

/// Deletes records that are too old, then the oldest ones until the rest fits. `all` holds a folder per browser.
fn prune(all: &Path, age: Duration, size: u64) {
    let mut files: Vec<_> = fs::read_dir(all)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|browser| fs::read_dir(browser.path()).ok())
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let about = entry.metadata().ok()?;
            Some((about.modified().ok()?, about.len(), entry.path()))
        })
        .collect();
    // The newest first, so that the oldest are the ones that do not fit.
    files.sort_by_key(|file| std::cmp::Reverse(file.0));
    let mut total = 0;
    for (changed, length, file) in files {
        total += length;
        if total > size || changed.elapsed().is_ok_and(|old| old > age) {
            let _ = fs::remove_file(file);
        }
    }
}

/// Applies the limits also when no agent has finished anything for a while.
pub fn prune_all(data: &Path) {
    prune(&data.join("proof"), AGE, SIZE);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browsers::tests::Folder;
    use serde_json::json;

    #[test]
    fn records_tools_and_addresses_without_secrets() {
        let data = Folder::new();
        let mut recorder = Recorder::new(folder(&data.0, "a1").unwrap());
        assert!(!recorder.finish(None));
        recorder.call(&json!(1), "browser_navigate");
        let text = "### Page\n- Page URL: https://me:pw@shop.example/orders?token=abc#key\n- Page Title: Orders";
        let reply = json!({ "id": 1, "result": { "content": [{ "type": "text", "text": text }] } });
        recorder.reply(&reply.to_string());
        recorder.call(&json!(2), "browser_type");
        assert!(recorder.finish(Some("aGk=".into())));

        let records = list(&data.0, "a1").unwrap();
        assert!(records[0].finished);
        let steps: Vec<_> = records[0]
            .steps
            .iter()
            .map(|step| (step.tool.as_str(), step.address.as_str()))
            .collect();
        assert_eq!(
            steps,
            [
                ("browser_navigate", "https://shop.example/orders"),
                ("browser_type", "")
            ]
        );
        let name = &records[0].name;
        assert_eq!(picture(&data.0, "a1", name).unwrap().unwrap(), "aGk=");
        assert!(picture(&data.0, "a1", "../1").is_err());
        assert_eq!(address("data:text/plain,secret"), "data:");

        delete(&data.0, "a1", Some(name)).unwrap();
        assert!(list(&data.0, "a1").unwrap().is_empty());
        delete(&data.0, "a1", None).unwrap();
    }

    #[test]
    fn keeps_the_newest_records_that_fit() {
        let data = Folder::new();
        let file = data.0.join("a1").join("1.json");
        write_private(&file, b"12345").unwrap();
        prune(&data.0, AGE, 5);
        assert!(file.exists());
        prune(&data.0, AGE, 4);
        assert!(!file.exists());
    }
}
