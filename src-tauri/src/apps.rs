//! The AI apps on this computer and our one entry in their settings.

mod harness;

use crate::browsers::write_private;
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{env, fs, io};

/// Pinned, so that npx can start it from its cache.
pub const MCP_PACKAGE: &str = "@playwright/mcp@0.0.88";
const NODE_MISSING: &str = "Node.js 20 or later is needed, and it was not found on this computer. Install it from https://nodejs.org, then try again.";

#[derive(Clone, Copy, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum App {
    ClaudeCode,
    ClaudeDesktop,
    Codex,
    Cursor,
    #[serde(rename = "workbuddy")]
    WorkBuddy,
    #[serde(rename = "deepseek-harness")]
    DeepSeekHarness,
}

const APPS: [App; 6] = [
    App::ClaudeCode,
    App::ClaudeDesktop,
    App::Codex,
    App::Cursor,
    App::WorkBuddy,
    App::DeepSeekHarness,
];

/// Tells an agent how to work in these browsers. It goes where an app looks for skills.
const SKILL: &str = include_str!("../../skill/SKILL.md");

#[derive(Serialize)]
pub struct AppState {
    id: App,
    name: &'static str,
    /// The name of our entry for this browser.
    entry: Option<String>,
    /// The entry starts this app from a place where it no longer is.
    stale: bool,
    problem: Option<String>,
}

/// What the entry starts: this program in connect mode.
pub struct Setup<'a> {
    pub browser_id: &'a str,
    pub browser_name: &'a str,
    pub program: &'a Path,
    pub data: &'a Path,
}

impl Setup<'_> {
    fn args(&self) -> Result<Vec<&str>, String> {
        let data = self
            .data
            .to_str()
            .ok_or("The data folder has a name that cannot be written into a settings file.")?;
        Ok(vec!["mcp", "--browser", self.browser_id, "--data", data])
    }
}

/// The path of this app that stays right after it has quit.
pub fn lasting_program(
    exe: PathBuf,
    appimage: Option<PathBuf>,
    appdir: Option<PathBuf>,
) -> Result<PathBuf, String> {
    // An AppImage runs from a folder that is gone after it quits. The variables of another AppImage can be inherited.
    if let (Some(appimage), Some(appdir)) = (appimage, appdir)
        && exe.starts_with(appdir)
    {
        return Ok(appimage);
    }
    let text = exe.to_string_lossy();
    if cfg!(target_os = "macos")
        && (text.starts_with("/Volumes/") || text.contains("/AppTranslocation/"))
    {
        return Err(
            "Move TabKoala Manager to the Applications folder, open it from there, then connect."
                .into(),
        );
    }
    Ok(exe)
}

pub fn this_program() -> Result<PathBuf, String> {
    let exe = env::current_exe().map_err(|error| error.to_string())?;
    lasting_program(
        exe,
        env::var_os("APPIMAGE").map(Into::into),
        env::var_os("APPDIR").map(Into::into),
    )
}

/// Where programs and settings are. Tests point this at a temporary folder.
pub struct Computer {
    pub home: PathBuf,
    /// Folders to search for programs.
    pub path: Vec<PathBuf>,
    /// Set for the programs this starts, and read in place of the variables of this process.
    pub vars: Vec<(&'static str, PathBuf)>,
}

impl Computer {
    /// An app opened from the Finder or a menu has almost no PATH, so the usual folders of these programs are added.
    pub fn this() -> Self {
        let home = env::home_dir().unwrap_or_default();
        let path: Vec<PathBuf> = env::var_os("PATH")
            .map(|path| env::split_paths(&path).collect())
            .unwrap_or_default();
        #[cfg(unix)]
        let path = {
            let mut path = path;
            for folder in [
                ".local/bin",
                ".claude/local",
                ".npm-global/bin",
                ".volta/bin",
                ".asdf/shims",
            ] {
                path.push(home.join(folder));
            }
            path.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
            path.extend(newest_first(&home.join(".nvm/versions/node"), "bin"));
            path.extend(newest_first(
                &home.join(".local/share/fnm/node-versions"),
                "installation/bin",
            ));
            path
        };
        let vars = [
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "APPDATA",
            "XDG_CONFIG_HOME",
            "WORKBUDDY_CONFIG_DIR",
        ]
        .into_iter()
        .filter_map(|name| {
            Some((
                name,
                env::var_os(name).filter(|value| !value.is_empty())?.into(),
            ))
        })
        .collect();
        Self { home, path, vars }
    }

    fn var(&self, name: &str) -> Option<&PathBuf> {
        self.vars
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value)
    }

    pub fn find(&self, program: &str) -> Option<PathBuf> {
        let extensions: &[&str] = if cfg!(windows) {
            &["exe", "cmd"]
        } else {
            &[""]
        };
        self.path.iter().find_map(|folder| {
            extensions
                .iter()
                .map(|extension| folder.join(program).with_extension(extension))
                .find(|file| file.is_file())
        })
    }

    /// A command with a PATH on which the program finds node.
    pub fn command(&self, program: &Path) -> Command {
        let own = program.parent().map(Path::to_path_buf);
        let node = self
            .find("node")
            .and_then(|node| node.parent().map(Path::to_path_buf));
        let path =
            env::join_paths(own.iter().chain(&node).chain(&self.path)).unwrap_or(OsString::new());
        let mut command = Command::new(program);
        command
            .env("PATH", path)
            .env("HOME", &self.home)
            .envs(self.vars.iter().map(|(name, value)| (name, value)));
        command.current_dir(&self.home);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // No console window.
        command
    }

    /// Runs a program and returns what it printed.
    fn run(&self, program: &Path, args: &[&str]) -> Result<String, String> {
        let name = program
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let output = self
            .command(program)
            .args(args)
            .stdin(Stdio::null())
            .output();
        let output = output.map_err(|error| format!("{name} could not start: {error}"))?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        let said = String::from_utf8_lossy(&output.stderr);
        let said: Vec<_> = said.trim().lines().rev().take(3).collect();
        Err(format!(
            "{name} reported an error: {}",
            said.into_iter().rev().collect::<Vec<_>>().join(" ")
        ))
    }

    /// The npx next to the first Node.js on the PATH that is new enough, or why there is none.
    pub fn npx(&self) -> Result<PathBuf, String> {
        let mut old = None;
        for folder in &self.path {
            let only = Computer {
                home: self.home.clone(),
                path: vec![folder.clone()],
                vars: self.vars.clone(),
            };
            let Some(node) = only.find("node") else {
                continue;
            };
            let Ok(version) = self.run(&node, &["--version"]) else {
                continue;
            };
            let major: u32 = version
                .trim()
                .trim_start_matches('v')
                .split('.')
                .next()
                .and_then(|text| text.parse().ok())
                .unwrap_or(0);
            if major < 20 {
                old.get_or_insert(version);
            } else if let Some(npx) = only.find("npx") {
                return Ok(npx);
            }
        }
        Err(match old {
            Some(version) => format!(
                "Node.js 20 or later is needed. This computer has {}.",
                version.trim()
            ),
            None => NODE_MISSING.into(),
        })
    }

    fn settings_file(&self, app: App) -> PathBuf {
        match app {
            App::ClaudeCode => self
                .var("CLAUDE_CONFIG_DIR")
                .unwrap_or(&self.home)
                .join(".claude.json"),
            App::ClaudeDesktop => {
                let base = if cfg!(target_os = "macos") {
                    self.home.join("Library/Application Support")
                } else if cfg!(windows) {
                    self.var("APPDATA")
                        .cloned()
                        .unwrap_or_else(|| self.home.join("AppData/Roaming"))
                } else {
                    self.var("XDG_CONFIG_HOME")
                        .cloned()
                        .unwrap_or_else(|| self.home.join(".config"))
                };
                base.join("Claude/claude_desktop_config.json")
            }
            App::Codex => self
                .var("CODEX_HOME")
                .cloned()
                .unwrap_or_else(|| self.home.join(".codex"))
                .join("config.toml"),
            App::Cursor => self.home.join(".cursor/mcp.json"),
            App::WorkBuddy => self.workbuddy().join("mcp.json"),
            App::DeepSeekHarness => {
                let file = |profile: &str| {
                    let profiles = self.home.join(".dsh/profiles");
                    profiles.join(profile).join("cordis.patch.yml")
                };
                let web = file("web");
                // The desktop app comes first. Without it, the profile of the web interface.
                if !file("desktop").parent().is_some_and(Path::is_dir) && web.is_file() {
                    web
                } else {
                    file("desktop")
                }
            }
        }
    }

    fn workbuddy(&self) -> PathBuf {
        self.var("WORKBUDDY_CONFIG_DIR")
            .cloned()
            .unwrap_or_else(|| self.home.join(".workbuddy"))
    }

    /// Where the skill goes for an app. None if the app has no skills that we know of.
    fn skill_file(&self, app: App) -> Option<PathBuf> {
        let skills = match app {
            App::ClaudeCode => self
                .var("CLAUDE_CONFIG_DIR")
                .cloned()
                .unwrap_or_else(|| self.home.join(".claude")),
            App::Codex | App::DeepSeekHarness => self.home.join(".agents"),
            App::WorkBuddy => self.workbuddy(),
            App::ClaudeDesktop | App::Cursor => return None,
        };
        Some(skills.join("skills/tabkoala-browser/SKILL.md"))
    }

    /// Writes the skill, or deletes it when the last app that reads it is disconnected. A file that the person changed
    /// is theirs.
    fn keep_skill(&self, app: App) -> Result<(), String> {
        let Some(file) = self.skill_file(app) else {
            return Ok(());
        };
        let used = APPS.into_iter().any(|other| {
            self.skill_file(other).as_ref() == Some(&file)
                && self.found(other)
                && self
                    .entries(other)
                    .is_ok_and(|entries| entries.iter().any(|(_, entry)| is_any_of_ours(entry)))
        });
        let text = fs::read_to_string(&file).ok();
        let ours = text.as_deref().is_none_or(is_our_skill);
        let current = skill_text(SKILL);
        if used && ours && text.as_ref() != Some(&current) {
            write_private(&file, current.as_bytes())?;
        } else if !used && ours && text.is_some() {
            let _ = fs::remove_file(&file);
            let _ = file.parent().map(fs::remove_dir);
        }
        Ok(())
    }

    fn found(&self, app: App) -> bool {
        match app {
            App::ClaudeCode => self.find("claude").is_some(),
            App::Codex => self.find("codex").is_some(),
            App::ClaudeDesktop | App::Cursor | App::WorkBuddy | App::DeepSeekHarness => {
                self.settings_file(app).parent().is_some_and(Path::is_dir)
            }
        }
    }

    /// The entries of an app: names and what they start.
    fn entries(&self, app: App) -> Result<Vec<(String, Value)>, String> {
        if app == App::Codex {
            let program = self.find("codex").ok_or("Codex was not found.")?;
            let list: Vec<Value> =
                serde_json::from_str(&self.run(&program, &["mcp", "list", "--json"])?)
                    .map_err(|error| format!("The list of Codex cannot be read: {error}"))?;
            return Ok(list
                .into_iter()
                .filter_map(|entry| Some((entry["name"].as_str()?.to_string(), entry)))
                .collect());
        }
        if app == App::DeepSeekHarness {
            return harness::entries(&self.settings_file(app));
        }
        let settings = read_settings(&self.settings_file(app))?;
        Ok(settings
            .get("mcpServers")
            .and_then(Value::as_object)
            .map(|servers| servers.clone().into_iter().collect())
            .unwrap_or_default())
    }

    pub fn apps(&self, browser_id: &str, program: Option<&Path>) -> Vec<AppState> {
        let state = |app: App| {
            let (entry, stale, problem) = match self.entries(app) {
                Ok(entries) => match entries
                    .into_iter()
                    .find(|(_, entry)| is_ours(entry, browser_id))
                {
                    Some((name, entry)) => (
                        Some(name),
                        program.is_some_and(|program| !mentions(&entry, program)),
                        None,
                    ),
                    None => (None, false, None),
                },
                Err(problem) => (None, false, Some(problem)),
            };
            let name = match app {
                App::ClaudeCode => "Claude Code",
                App::ClaudeDesktop => "Claude Desktop",
                App::Codex => "Codex",
                App::Cursor => "Cursor",
                App::WorkBuddy => "WorkBuddy",
                App::DeepSeekHarness => "DeepSeek Harness",
            };
            AppState {
                id: app,
                name,
                entry,
                stale,
                problem,
            }
        };
        APPS.into_iter()
            .filter(|app| self.found(*app))
            .map(state)
            .collect()
    }

    /// Downloads the Playwright MCP server, so that the first start by an AI app is quick, and says why Node.js cannot be
    /// used. It can take minutes, so no settings are held up by it.
    pub fn download_server(&self) -> Result<(), String> {
        self.run(&self.npx()?, &["-y", MCP_PACKAGE, "--version"])
            .map(drop)
    }

    /// Writes our entry. A second call replaces it.
    pub fn connect(&self, app: App, setup: &Setup) -> Result<(), String> {
        self.add_entry(app, setup)?;
        self.keep_skill(app)
    }

    fn add_entry(&self, app: App, setup: &Setup) -> Result<(), String> {
        let args = setup.args()?;
        let program = setup
            .program
            .to_str()
            .ok_or("This app is in a folder whose name cannot be written into a settings file.")?;

        let entries = self.entries(app)?;
        let ours = entries
            .iter()
            .find(|(_, entry)| is_ours(entry, setup.browser_id))
            .map(|(name, _)| name.clone());
        let name = ours.clone().unwrap_or_else(|| {
            free_name(setup.browser_name, |name| {
                entries.iter().any(|(other, _)| other == name)
            })
        });
        match app {
            App::DeepSeekHarness => {
                // It takes names of up to 32 characters.
                let name = ours.clone().unwrap_or_else(|| {
                    let start: String = setup.browser_name.chars().take(20).collect();
                    free_name(&start, |name| {
                        entries.iter().any(|(other, _)| other == name)
                    })
                });
                let file = self.settings_file(app);
                harness::connect(&file, setup.browser_id, &name, program, &args)
            }
            App::ClaudeDesktop | App::Cursor | App::WorkBuddy => {
                change_settings(&self.settings_file(app), |servers| {
                    let entry = servers.entry(name).or_insert_with(|| json!({}));
                    if !entry.is_object() {
                        *entry = json!({});
                    }
                    // Only these two are ours. The user may have added others, such as env.
                    entry["command"] = program.into();
                    entry["args"] = args.into();
                })
            }
            App::ClaudeCode | App::Codex => {
                let tool = if app == App::ClaudeCode {
                    "claude"
                } else {
                    "codex"
                };
                let tool = self.find(tool).ok_or("The app was not found.")?;
                let before = entries
                    .iter()
                    .find(|(_, entry)| is_ours(entry, setup.browser_id))
                    .and_then(|(_, entry)| command_line(entry));
                // Variables that the user added to our entry go into the new one.
                let env: Vec<&str> = before
                    .iter()
                    .flat_map(|(env, _)| env)
                    .flat_map(|pair| ["--env", pair])
                    .collect();
                let add = |line: &[&str]| {
                    let start: &[&str] = if app == App::ClaudeCode {
                        &["mcp", "add", "--scope", "user"]
                    } else {
                        &["mcp", "add"]
                    };
                    self.run(&tool, &[start, &[&name], &env, &["--"], line].concat())
                        .map(drop)
                };
                if ours.is_some() {
                    self.remove_entry(app, setup.browser_id)?;
                }
                let result = add(&[&[program], &args[..]].concat());
                if let (Err(_), Some((_, before))) = (&result, &before) {
                    // The old entry is better than none. The user gets the first error.
                    let _ = add(&before.iter().map(String::as_str).collect::<Vec<_>>());
                }
                result
            }
        }
    }

    /// Before a browser is deleted. A settings file that does not name it cannot hold an entry for it.
    pub fn disconnect_all(&self, browser_id: &str) -> Result<(), String> {
        for app in APPS.into_iter().filter(|app| self.found(*app)) {
            if let Err(problem) = self.disconnect(app, browser_id)
                && fs::read_to_string(self.settings_file(app))
                    .is_ok_and(|text| text.contains(browser_id))
            {
                return Err(problem);
            }
        }
        Ok(())
    }

    /// Removes the entries for this browser and nothing else.
    pub fn disconnect(&self, app: App, browser_id: &str) -> Result<(), String> {
        self.remove_entry(app, browser_id)?;
        self.keep_skill(app)
    }

    fn remove_entry(&self, app: App, browser_id: &str) -> Result<(), String> {
        let names: Vec<String> = self
            .entries(app)?
            .into_iter()
            .filter(|(_, entry)| is_ours(entry, browser_id))
            .map(|(name, _)| name)
            .collect();
        if names.is_empty() {
            return Ok(());
        }
        match app {
            App::DeepSeekHarness => harness::disconnect(&self.settings_file(app), browser_id),
            App::ClaudeDesktop | App::Cursor | App::WorkBuddy => {
                change_settings(&self.settings_file(app), |servers| {
                    // shift_remove keeps the order of the other entries.
                    names
                        .iter()
                        .for_each(|name| drop(servers.shift_remove(name)));
                })
            }
            App::ClaudeCode | App::Codex => names.iter().try_for_each(|name| {
                let (tool, line) = match app {
                    App::ClaudeCode => ("claude", vec!["mcp", "remove", "--scope", "user", name]),
                    _ => ("codex", vec!["mcp", "remove", name]),
                };
                let tool = self.find(tool).ok_or("The app was not found.")?;
                self.run(&tool, &line).map(drop)
            }),
        }
    }
}

#[cfg(unix)]
fn newest_first(versions: &Path, bin: &str) -> Vec<PathBuf> {
    let number = |path: &PathBuf| -> Vec<u32> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        name.trim_start_matches('v')
            .split('.')
            .map(|part| part.parse().unwrap_or(0))
            .collect()
    };
    let mut folders: Vec<PathBuf> = fs::read_dir(versions)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    folders.sort_by_key(|path| std::cmp::Reverse(number(path)));
    folders.into_iter().map(|folder| folder.join(bin)).collect()
}

/// Whether an entry starts the connect mode of the Manager for this browser, whatever its name is.
fn is_ours(entry: &Value, browser_id: &str) -> bool {
    match entry {
        Value::Array(list) => list
            .windows(3)
            .any(|w| w[0] == "mcp" && w[1] == "--browser" && w[2] == browser_id),
        Value::Object(object) => object.values().any(|value| is_ours(value, browser_id)),
        _ => false,
    }
}

/// Ends the comment of the skill, before which the hash of the text goes.
const SKILL_COMMENT: &str = " -->\n";

fn hex(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The skill as it is written, with the hash of its own text.
fn skill_text(text: &str) -> String {
    let marked = format!(" sha256:{}{SKILL_COMMENT}", hex(text));
    text.replacen(SKILL_COMMENT, &marked, 1)
}

/// Whether the Manager wrote this text, in this version or an earlier one, and nobody has changed it since.
fn is_our_skill(text: &str) -> bool {
    let Some((before, rest)) = text.split_once(" sha256:") else {
        return false;
    };
    let Some((hash, after)) = rest.split_once(SKILL_COMMENT) else {
        return false;
    };
    hash == hex(&format!("{before}{SKILL_COMMENT}{after}"))
}

/// Whether an entry starts the connect mode of the Manager, for any browser.
fn is_any_of_ours(entry: &Value) -> bool {
    match entry {
        Value::Array(list) => list
            .windows(2)
            .any(|w| w[0] == "mcp" && w[1] == "--browser"),
        Value::Object(object) => object.values().any(is_any_of_ours),
        _ => false,
    }
}

/// The variables of an entry as NAME=value, then its program and arguments, wherever in it they are.
fn command_line(entry: &Value) -> Option<(Vec<String>, Vec<String>)> {
    if let Some(command) = entry["command"].as_str() {
        let env = entry["env"].as_object().into_iter().flatten();
        let env = env
            .filter_map(|(name, value)| Some(format!("{name}={}", value.as_str()?)))
            .collect();
        let args = entry["args"].as_array().into_iter().flatten();
        let words = std::iter::once(command)
            .chain(args.filter_map(Value::as_str))
            .map(String::from)
            .collect();
        return Some((env, words));
    }
    entry.as_object()?.values().find_map(command_line)
}

fn mentions(entry: &Value, program: &Path) -> bool {
    match entry {
        Value::String(text) => Path::new(text) == program,
        Value::Array(list) => list.iter().any(|value| mentions(value, program)),
        Value::Object(object) => object.values().any(|value| mentions(value, program)),
        _ => false,
    }
}

/// "tabkoala-" and the name of the browser, with a number if another entry has that name already.
fn free_name(browser: &str, taken: impl Fn(&str) -> bool) -> String {
    let words: Vec<String> = browser
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(String::from)
        .collect();
    let base = if words.is_empty() {
        "tabkoala-browser".into()
    } else {
        format!("tabkoala-{}", words.join("-"))
    };
    let base: String = base.chars().take(40).collect();
    let numbered = (2..).map(|number| format!("{base}-{number}"));
    std::iter::once(base.clone())
        .chain(numbered)
        .find(|name| !taken(name))
        .unwrap_or(base)
}

/// A missing or empty file has no settings. Anything that is not a JSON object is left alone.
fn read_settings(file: &Path) -> Result<Map<String, Value>, String> {
    let explain = |why: &str| {
        format!(
            "{} {why}, so it was left as it is. Correct the file, then try again.",
            file.display()
        )
    };
    let text = match fs::read(file) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => return Err(explain(&format!("cannot be read ({error})"))),
    };
    if text.iter().all(u8::is_ascii_whitespace) {
        return Ok(Map::new());
    }
    match serde_json::from_slice::<Value>(&text) {
        Ok(Value::Object(settings)) if settings.get("mcpServers").is_none_or(Value::is_object) => {
            Ok(settings)
        }
        Ok(_) => Err(explain("does not have the expected form")),
        Err(error) => Err(explain(&format!("is not valid JSON ({error})"))),
    }
}

fn change_settings(
    file: &Path,
    change: impl FnOnce(&mut Map<String, Value>),
) -> Result<(), String> {
    let mut settings = read_settings(file)?;
    let servers = settings.entry("mcpServers").or_insert_with(|| json!({}));
    change(
        servers
            .as_object_mut()
            .ok_or("The settings have an unexpected form.")?,
    );
    let mut text = serde_json::to_vec_pretty(&settings).map_err(|error| error.to_string())?;
    text.push(b'\n');
    replace_settings(file, &text)
}

/// Writes a settings file through a link, if it is one, and keeps who may read it.
fn replace_settings(file: &Path, text: &[u8]) -> Result<(), String> {
    let target = match fs::canonicalize(file) {
        Ok(target) => target,
        Err(_) if fs::symlink_metadata(file).is_ok_and(|metadata| metadata.is_symlink()) => {
            let file = file.display();
            return Err(format!(
                "{file} is a link to a file that is not there, so it was left as it is. Correct the link, then try again."
            ));
        }
        Err(_) => file.to_path_buf(),
    };
    let permissions = fs::metadata(&target)
        .map(|metadata| metadata.permissions())
        .ok();
    write_private(&target, text)?;
    if let Some(permissions) = permissions {
        let _ = fs::set_permissions(&target, permissions);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use crate::browsers::tests::powershell;
    use crate::browsers::tests::{Folder, Watch, built_program, one_browser_test};

    const OTHERS: &str = r#"{"theme":"dark","mcpServers":{"zeta":{"command":"z","args":["1"],"env":{"KEY":"secret"}},"tabkoala-work":{"command":"their own"},"alpha":{"url":"https://example.com/mcp"}},"big":12345678901234567,"nested":{"b":1,"a":[true,null,1.5]}}"#;

    #[test]
    fn changes_only_our_own_entry() {
        let folder = Folder::new();
        let file = folder.0.join("config.json");
        fs::write(&file, OTHERS).unwrap();
        let entry =
            json!({ "command": "manager", "args": ["mcp", "--browser", "abc", "--data", "/d"] });
        let name = free_name("Work", |name| {
            read_settings(&file).unwrap()["mcpServers"]
                .get(name)
                .is_some()
        });
        assert_eq!(name, "tabkoala-work-2");
        for _ in 0..2 {
            change_settings(&file, |servers| {
                drop(servers.insert(name.clone(), entry.clone()))
            })
            .unwrap();
        }
        let after = read_settings(&file).unwrap();
        let ours: Vec<_> = after["mcpServers"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(_, v)| is_ours(v, "abc"))
            .collect();
        assert_eq!(ours.len(), 1);
        assert!(!is_ours(&after["mcpServers"][&name], "ab"));

        change_settings(&file, |servers| drop(servers.shift_remove(&name))).unwrap();
        let before: Value = serde_json::from_str(OTHERS).unwrap();
        // Compared as compact text, so that the order of the keys counts too.
        assert_eq!(
            serde_json::to_string(&read_settings(&file).unwrap()).unwrap(),
            serde_json::to_string(&before).unwrap()
        );
    }

    #[test]
    fn leaves_a_broken_file_as_it_is() {
        let folder = Folder::new();
        let file = folder.0.join("config.json");
        for broken in [
            "{\"mcpServers\": {",
            "[1]",
            "{\"mcpServers\": 3}",
            "// comment\n{}",
        ] {
            fs::write(&file, broken).unwrap();
            let error =
                change_settings(&file, |servers| drop(servers.insert("a".into(), json!({}))))
                    .unwrap_err();
            assert!(error.contains("left as it is"), "{error}");
            assert_eq!(fs::read_to_string(&file).unwrap(), broken);
        }
    }

    #[cfg(unix)]
    #[test]
    fn keeps_links_and_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let folder = Folder::new();
        let real = folder.0.join("real.json");
        let link = folder.0.join("link.json");
        fs::write(&real, "{}").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o640)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        change_settings(&link, |servers| drop(servers.insert("a".into(), json!({})))).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        let dangling = folder.0.join("dangling.json");
        std::os::unix::fs::symlink(folder.0.join("gone/away.json"), &dangling).unwrap();
        assert!(
            change_settings(&dangling, |servers| drop(
                servers.insert("a".into(), json!({}))
            ))
            .is_err()
        );
        assert!(fs::symlink_metadata(&dangling).unwrap().is_symlink());
        assert_eq!(
            fs::metadata(&real).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert!(fs::read_to_string(&real).unwrap().contains("\"a\""));
    }

    /// With scripts that stand in for Node.js and npx, so that no real program or setting is used.
    #[cfg(unix)]
    #[test]
    fn connects_once_and_disconnects_without_touching_the_rest() {
        use std::os::unix::fs::PermissionsExt;
        let folder = Folder::new();
        let bin = folder.0.join("bin");
        let home = folder.0.join("home");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(home.join(".cursor")).unwrap();
        let script = |name: &str, body: &str| {
            fs::write(bin.join(name), format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o700)).unwrap();
        };
        let computer = Computer {
            home: home.clone(),
            path: vec![bin.clone()],
            vars: vec![],
        };
        let setup = Setup {
            browser_id: "abc",
            browser_name: "Work",
            program: Path::new("/manager"),
            data: &folder.0,
        };
        let file = home.join(".cursor/mcp.json");
        fs::write(&file, OTHERS).unwrap();

        assert_eq!(computer.download_server().unwrap_err(), NODE_MISSING);
        script("node", "echo v18.20.0");
        assert!(
            computer
                .download_server()
                .unwrap_err()
                .contains("This computer has v18.20.0")
        );
        script("node", "echo v22.0.0");
        script("npx", "echo no network >&2; exit 1");
        assert!(
            computer
                .download_server()
                .unwrap_err()
                .contains("no network")
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), OTHERS);

        script("npx", "exit 0");
        computer.connect(App::Cursor, &setup).unwrap();
        computer.connect(App::Cursor, &setup).unwrap();
        let ours = computer
            .entries(App::Cursor)
            .unwrap()
            .into_iter()
            .filter(|(_, entry)| is_ours(entry, "abc"))
            .count();
        assert_eq!(ours, 1);
        // What the user added to our entry stays when it is connected again.
        change_settings(&file, |servers| {
            servers["tabkoala-work-2"]["env"] = json!({ "A": "1" })
        })
        .unwrap();
        computer.connect(App::Cursor, &setup).unwrap();
        assert_eq!(
            read_settings(&file).unwrap()["mcpServers"]["tabkoala-work-2"]["env"]["A"],
            "1"
        );
        computer.disconnect(App::Cursor, "abc").unwrap();
        let before: Value = serde_json::from_str(OTHERS).unwrap();
        assert_eq!(
            serde_json::to_string(&read_settings(&file).unwrap()).unwrap(),
            serde_json::to_string(&before).unwrap()
        );
    }

    /// Claude Code and Codex are changed with their own commands. Stand-ins record what they are given.
    #[cfg(unix)]
    #[test]
    fn gives_claude_and_codex_their_own_commands() {
        use std::os::unix::fs::PermissionsExt;
        let folder = Folder::new();
        let bin = folder.0.join("bin");
        let home = folder.0.join("home");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(home.join(".cursor")).unwrap();
        fs::create_dir_all(home.join("Library/Application Support/Claude")).unwrap();
        fs::create_dir_all(home.join(".config/Claude")).unwrap();
        let log = folder.0.join("log");
        let script = |name: &str, body: String| {
            fs::write(bin.join(name), format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o700)).unwrap();
        };
        script("node", "echo v22.0.0".into());
        script("npx", "exit 0".into());
        script(
            "claude",
            format!("echo claude \"$@\" >> '{}'", log.display()),
        );
        let listed = r#"[{"name":"tabkoala-work","transport":{"command":"/old","args":["mcp","--browser","abc"]}}]"#;
        script(
            "codex",
            format!(
                "if [ \"$2\" = list ]; then echo '{listed}'; else echo codex \"$@\" >> '{}'; fi",
                log.display()
            ),
        );
        let computer = Computer {
            home: home.clone(),
            path: vec![bin.clone()],
            vars: vec![],
        };
        let setup = Setup {
            browser_id: "abc",
            browser_name: "Work",
            program: Path::new("/manager"),
            data: Path::new("/d"),
        };

        let states = computer.apps("abc", Some(Path::new("/manager")));
        let found: Vec<_> = states
            .iter()
            .map(|state| (state.name, state.entry.is_some(), state.stale))
            .collect();
        assert_eq!(
            found,
            [
                ("Claude Code", false, false),
                ("Claude Desktop", false, false),
                ("Codex", true, true),
                ("Cursor", false, false)
            ]
        );

        computer.connect(App::ClaudeCode, &setup).unwrap();
        computer.connect(App::Codex, &setup).unwrap();
        computer.disconnect_all("abc").unwrap();
        // The stand-in for Claude Code writes no settings, so there is nothing to remove there.
        assert_eq!(
            fs::read_to_string(&log)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            [
                "claude mcp add --scope user tabkoala-work -- /manager mcp --browser abc --data /d",
                "codex mcp remove tabkoala-work",
                "codex mcp add tabkoala-work -- /manager mcp --browser abc --data /d",
                "codex mcp remove tabkoala-work",
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn keeps_the_old_entry_when_connecting_again_fails() {
        use std::os::unix::fs::PermissionsExt;
        let folder = Folder::new();
        let bin = folder.0.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let log = folder.0.join("log");
        for (name, body) in [
            ("node", "echo v22.0.0".to_string()),
            ("npx", "exit 0".to_string()),
            // Adding the new program fails.
            (
                "claude",
                format!(
                    "echo \"$@\" >> '{}'; case \"$*\" in *add*/new*) exit 1;; esac",
                    log.display()
                ),
            ),
        ] {
            fs::write(bin.join(name), format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o700)).unwrap();
        }
        let computer = Computer {
            home: folder.0.clone(),
            path: vec![bin],
            vars: vec![],
        };
        let old = r#"{"mcpServers":{"tabkoala-work":{"command":"/old","args":["mcp","--browser","abc"],"env":{"A":"1"}}}}"#;
        fs::write(folder.0.join(".claude.json"), old).unwrap();
        let setup = Setup {
            browser_id: "abc",
            browser_name: "Work",
            program: Path::new("/new"),
            data: Path::new("/d"),
        };
        assert!(computer.connect(App::ClaudeCode, &setup).is_err());
        assert_eq!(
            fs::read_to_string(log).unwrap().lines().last(),
            Some("mcp add --scope user tabkoala-work --env A=1 -- /old mcp --browser abc")
        );
    }

    #[cfg(unix)]
    #[test]
    fn writes_only_a_path_that_lasts() {
        let path = |text: &str| Some(PathBuf::from(text));
        let image = lasting_program(
            "/tmp/.mount_a/usr/bin/m".into(),
            path("/home/a/M.AppImage"),
            path("/tmp/.mount_a"),
        );
        assert_eq!(image.unwrap(), Path::new("/home/a/M.AppImage"));
        let inherited = lasting_program(
            "/usr/bin/m".into(),
            path("/home/a/Other.AppImage"),
            path("/tmp/.mount_b"),
        );
        assert_eq!(inherited.unwrap(), Path::new("/usr/bin/m"));
        for gone in [
            "/Volumes/TabKoala/M.app/Contents/MacOS/m",
            "/private/var/folders/x/AppTranslocation/1/d/M.app/Contents/MacOS/m",
        ] {
            assert_eq!(
                lasting_program(gone.into(), None, None).is_err(),
                cfg!(target_os = "macos")
            );
        }
    }

    /// One check of the whole way, with real programs and temporary settings. Needs TABKOALA_BROWSER_PATH, Node.js,
    /// the network and a built app (cargo build --release), which check.sh provides.
    #[test]
    fn an_ai_app_reads_a_page_with_the_configured_command() {
        use crate::browsers::{Manager, Settings};
        use std::io::{BufRead, BufReader, Write};

        let _alone = one_browser_test();
        let watch = Watch::new("end to end");
        let folder = Folder::new();
        let home = folder.0.join("home");
        let data = folder.0.join("data");
        for made in [".cursor", "claude", "codex"] {
            fs::create_dir_all(home.join(made)).unwrap();
        }
        let this = Computer::this();
        let computer = Computer {
            home: home.clone(),
            path: this.path,
            vars: vec![
                ("CLAUDE_CONFIG_DIR", home.join("claude")),
                ("CODEX_HOME", home.join("codex")),
            ],
        };
        let browser = std::env::var_os("TABKOALA_BROWSER_PATH").expect("set TABKOALA_BROWSER_PATH");
        let manager = Manager::new(data.clone(), Some(browser.into()));
        manager.save_for_connect().unwrap();
        let id = manager
            .save(
                None,
                Settings {
                    name: "Work".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let program = built_program();
        assert!(program.is_file(), "run cargo build --release first");
        let setup = Setup {
            browser_id: &id,
            browser_name: "Work",
            program: &program,
            data: &data,
        };

        let mut ran = vec![];
        for app in APPS.into_iter().filter(|app| computer.found(*app)) {
            let ours = |computer: &Computer| {
                computer
                    .entries(app)
                    .unwrap()
                    .into_iter()
                    .filter(|(_, entry)| is_ours(entry, &id))
                    .map(|(name, _)| name)
                    .collect::<Vec<_>>()
            };
            watch.step(&format!("connect {}", serde_json::to_string(&app).unwrap()));
            computer.download_server().unwrap();
            computer.connect(app, &setup).unwrap();
            computer.connect(app, &setup).unwrap();
            assert_eq!(ours(&computer), ["tabkoala-work"]);
            ran.push(
                serde_json::to_value(app)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_string(),
            );
            if app != App::Cursor {
                computer.disconnect(app, &id).unwrap();
                assert!(ours(&computer).is_empty());
            }
        }

        println!("connected twice, one entry: {}", ran.join(","));
        // CI installs Claude Code and Codex, and says here which apps must have run.
        if let Ok(expected) = std::env::var("TABKOALA_EXPECT_APPS") {
            assert_eq!(ran.join(","), expected);
        }

        let entry =
            read_settings(&home.join(".cursor/mcp.json")).unwrap()["mcpServers"]["tabkoala-work"]
                .clone();
        let args: Vec<&str> = entry["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_str().unwrap())
            .collect();
        let mut server = computer
            .command(Path::new(entry["command"].as_str().unwrap()))
            .args(args)
            .arg("--headless")
            .env_remove("TABKOALA_BROWSER_PATH")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = server.stdin.take().unwrap();
        let mut output = BufReader::new(server.stdout.take().unwrap()).lines();
        let mut number = 0;
        let mut ask = |method: &str, params: Value| {
            number += 1;
            watch.step(&format!(
                "{method} {}",
                params["name"].as_str().unwrap_or_default()
            ));
            writeln!(
                input,
                "{}",
                json!({ "jsonrpc": "2.0", "id": number, "method": method, "params": params })
            )
            .unwrap();
            loop {
                let line = output.next().expect("the server ended").unwrap();
                let reply: Value = serde_json::from_str(&line).unwrap();
                if reply["id"] == number {
                    assert!(
                        reply["result"].is_object() && reply["result"]["isError"] != true,
                        "{line}"
                    );
                    return reply["result"].to_string();
                }
            }
        };
        ask(
            "initialize",
            json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "check", "version": "1" } }),
        );
        assert_eq!(manager.list().unwrap()[0].status, "stopped");
        let call = |name: &str, arguments: Value| json!({ "name": name, "arguments": arguments });
        // The second round is after the browser was closed: the next call starts it again.
        for round in 1..=2 {
            ask(
                "tools/call",
                call("browser_navigate", json!({ "url": "https://example.com" })),
            );
            let title = ask(
                "tools/call",
                call(
                    "browser_evaluate",
                    json!({ "function": "() => document.title" }),
                ),
            );
            assert!(title.contains("Example Domain"), "{title}");
            println!("round {round}: the browser started and the title is Example Domain");
            assert_eq!(manager.list().unwrap()[0].status, "running");
            // As after a sign-in: a cookie that is kept and one of the session are still there the second time.
            if round == 1 {
                let set = "() => { document.cookie = 'kept=1; max-age=3600'; document.cookie = 'session=1'; }";
                ask(
                    "tools/call",
                    call("browser_evaluate", json!({ "function": set })),
                );
            } else {
                let cookies = ask(
                    "tools/call",
                    call(
                        "browser_evaluate",
                        json!({ "function": "() => document.cookie" }),
                    ),
                );
                assert!(
                    cookies.contains("kept=1") && cookies.contains("session=1"),
                    "{cookies}"
                );
            }
            watch.step("stop");
            manager.stop(&id).unwrap();
        }
        watch.step("end of the server");
        drop(input);
        assert!(server.wait().unwrap().success());
    }

    /// The name of the program whose window is in front.
    #[cfg(any(windows, target_os = "macos"))]
    fn front() -> String {
        let mut command = if cfg!(windows) {
            let script = "Add-Type 'using System; using System.Runtime.InteropServices; public class W { \
                [DllImport(\"user32.dll\")] public static extern IntPtr GetForegroundWindow(); \
                [DllImport(\"user32.dll\")] public static extern int GetWindowThreadProcessId(IntPtr w, out int p); }'; \
                $p = 0; [void][W]::GetWindowThreadProcessId([W]::GetForegroundWindow(), [ref]$p); (Get-Process -Id $p).ProcessName";
            let mut command = crate::browsers::tests::powershell();
            command.args(["-Command", script]);
            command
        } else {
            let mut command = Command::new("sh");
            command.args(["-c", "lsappinfo info -only name $(lsappinfo front)"]);
            command
        };
        String::from_utf8_lossy(&command.output().unwrap().stdout)
            .trim()
            .to_string()
    }

    /// The way of an AI app with a browser that has a window, started by TABKOALA_PROGRAM or the built app. It opens
    /// windows, so only CI runs it. On Linux it is also without the display variables, as AI apps start it.
    #[test]
    #[ignore = "opens windows; CI runs it"]
    fn an_ai_app_starts_a_browser_with_a_window() {
        use crate::browsers::{Manager, Settings};
        use std::io::{BufRead, BufReader, Write};

        let _alone = one_browser_test();
        let watch = Watch::new("window");
        let folder = Folder::new();
        let data = folder.0.join("data");
        let browser = std::env::var_os("TABKOALA_BROWSER_PATH").expect("set TABKOALA_BROWSER_PATH");
        let manager = Manager::new(data.clone(), Some(browser.into()));
        manager.save_for_connect().unwrap();
        let id = manager
            .save(
                None,
                Settings {
                    name: "Window".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        let program = std::env::var_os("TABKOALA_PROGRAM")
            .map(PathBuf::from)
            .unwrap_or_else(built_program);

        // Another program in front, as the one the user works in.
        #[cfg(windows)]
        let mut notepad = Command::new("notepad").spawn().unwrap();
        #[cfg(windows)]
        std::thread::sleep(std::time::Duration::from_secs(3));
        #[cfg(any(windows, target_os = "macos"))]
        crate::browsers::tests::other_program_in_front();
        std::thread::sleep(std::time::Duration::from_secs(5));
        #[cfg(any(windows, target_os = "macos"))]
        let before = front();

        let mut command = Command::new(&program);
        command.args(["mcp", "--browser", &id, "--data"]).arg(&data);
        #[cfg(target_os = "linux")]
        for name in [
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XAUTHORITY",
            "XDG_RUNTIME_DIR",
        ] {
            command.env_remove(name);
        }
        let mut server = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = server.stdin.take().unwrap();
        let mut output = BufReader::new(server.stdout.take().unwrap()).lines();
        let requests = [
            (
                "initialize",
                json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "check", "version": "1" } }),
            ),
            (
                "tools/call",
                json!({ "name": "browser_navigate", "arguments": { "url": "https://example.com" } }),
            ),
        ];
        for (number, (method, params)) in requests.into_iter().enumerate() {
            watch.step(method);
            writeln!(
                input,
                "{}",
                json!({ "jsonrpc": "2.0", "id": number, "method": method, "params": params })
            )
            .unwrap();
            loop {
                let line = output.next().expect("the server ended").unwrap();
                let reply: Value = serde_json::from_str(&line).unwrap();
                if reply["id"] == number {
                    assert!(
                        reply["result"].is_object() && reply["result"]["isError"] != true,
                        "{line}"
                    );
                    break;
                }
            }
        }
        watch.step("look at the windows");
        std::thread::sleep(std::time::Duration::from_secs(5));
        #[cfg(any(windows, target_os = "macos"))]
        {
            let started = front();
            // The user clicks Show in the Manager, which is then in front and may pass that on. A key press that this
            // test sends gives it the same right on Windows.
            #[cfg(windows)]
            unsafe {
                use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                    KEYEVENTF_KEYUP, VK_F22, keybd_event,
                };
                // Not ALT, which opens the menu of Notepad.
                keybd_event(VK_F22 as u8, 0, 0, 0);
                keybd_event(VK_F22 as u8, 0, KEYEVENTF_KEYUP, 0);
            }
            // Tells a missing right apart from a call that has no effect.
            #[cfg(windows)]
            unsafe {
                use windows_sys::Win32::UI::WindowsAndMessaging::{
                    ASFW_ANY, AllowSetForegroundWindow,
                };
                println!(
                    "AllowSetForegroundWindow returned {}",
                    AllowSetForegroundWindow(ASFW_ANY)
                );
            }
            manager.show(&id).unwrap();
            std::thread::sleep(std::time::Duration::from_secs(3));
            let shown = front();
            println!(
                "front: before {before}, after the AI started the browser {started}, after Show {shown}"
            );
            let commands = crate::browsers::tests::report_focus(&manager, &id, front);
            if cfg!(windows) && !before.eq_ignore_ascii_case("notepad") {
                println!(
                    "::warning::This machine cannot test the foreground: {before} stays in front of Notepad."
                );
            } else {
                assert_eq!(started, before, "the browser took the focus");
                if cfg!(windows) {
                    for (method, before, after) in &commands {
                        assert_eq!(after, before, "{method} took the focus");
                    }
                }
                assert!(
                    shown.to_lowercase().contains("chrome"),
                    "Show did not bring the browser to the front: {shown}"
                );
            }
        }
        // The agent asks for help while the Manager is closed. The Manager starts, and the answer reaches the agent.
        watch.step("ask_user");
        // Shows which processes hold a WebView2 folder, such as those of the Manager that ran before.
        #[cfg(windows)]
        powershell()
            .args(["-Command", "Get-CimInstance Win32_Process -Filter \"Name='msedgewebview2.exe'\" | ForEach-Object CommandLine"])
            .status()
            .unwrap();
        #[cfg(any(windows, target_os = "macos"))]
        crate::browsers::tests::other_program_in_front();
        let ask = json!({ "name": "ask_user", "arguments": { "reason": "Sign in." } });
        writeln!(
            input,
            "{}",
            json!({ "jsonrpc": "2.0", "id": "ask", "method": "tools/call", "params": ask })
        )
        .unwrap();
        let log = || fs::read_to_string(data.join(crate::connect::MANAGER_LOG)).unwrap_or_default();
        let asked = std::time::Instant::now();
        while crate::ask::manager_lock(&data).is_some() {
            if asked.elapsed() > std::time::Duration::from_secs(40) {
                // The reply says why the Manager did not start.
                panic!("{:?}\n{}", output.next(), log());
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        // Time to show the question.
        std::thread::sleep(std::time::Duration::from_secs(10));
        // A person checks in this picture that the question can be seen.
        if let Some(shots) = std::env::var_os("TABKOALA_SHOTS") {
            crate::browsers::tests::capture_screen(&PathBuf::from(shots).join("question.png"));
        }
        #[cfg(any(windows, target_os = "macos"))]
        println!("front while the agent waits: {}", front());
        #[cfg(target_os = "macos")]
        assert!(front().to_lowercase().contains("chrome"));
        println!("the Manager printed: {}", log());
        assert_eq!(crate::browsers::tests::question_window(), "front");
        assert!(
            crate::ask::manager_lock(&data).is_none(),
            "the Manager ended: {}",
            log()
        );
        crate::ask::answer(&data, &crate::ask::waiting(&data)[0].id, true).unwrap();
        let reply = output.next().expect("the server ended").unwrap();
        assert!(reply.contains("The person says it is done"), "{reply}");
        // It was started only to ask, so it ends.
        let answered = std::time::Instant::now();
        while crate::ask::manager_lock(&data).is_none() {
            assert!(
                answered.elapsed().as_secs() < 30,
                "the Manager did not end: {}",
                log()
            );
            std::thread::sleep(std::time::Duration::from_millis(100));
        }

        drop(input);
        server.wait().unwrap();
        // The browser stays open. It must not hold the pipe to the AI app, which waits for its end.
        watch.step("the output ends");
        output.map_while(Result::ok).for_each(drop);
        assert_eq!(manager.list().unwrap()[0].status, "running");
        manager.stop(&id).unwrap();
        #[cfg(windows)]
        notepad.kill().unwrap();
        #[cfg(windows)]
        notepad.wait().unwrap();
    }

    #[test]
    fn knows_its_own_skill_from_an_earlier_version() {
        let earlier = skill_text("<!-- ours -->\nOld words.\n");
        assert!(is_our_skill(&earlier));
        assert!(is_our_skill(&skill_text(SKILL)));
        assert!(!is_our_skill(&earlier.replace("Old", "My")));
        assert!(!is_our_skill(SKILL));
    }

    #[test]
    fn names_entries_after_the_browser() {
        assert_eq!(
            free_name("Research agent #2", |_| false),
            "tabkoala-research-agent-2"
        );
        assert_eq!(free_name("研究", |_| false), "tabkoala-browser");
        assert_eq!(
            free_name("研究", |name| name == "tabkoala-browser"),
            "tabkoala-browser-2"
        );
    }
}
