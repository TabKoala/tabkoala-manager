//! Connect mode: what an AI app starts. It passes messages to the Playwright MCP server, and starts the browser when
//! the first tool is used. It adds one tool of its own, to ask the person at the computer for help.

use crate::apps::{Computer, MCP_PACKAGE};
use crate::ask;
use crate::browsers::Manager;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};

const ASK: &str = "ask_user";
/// Shorter than the time AI apps give a tool.
const PATIENCE: Duration = Duration::from_secs(45);
const BUSY: &str = "The person at this computer is using this browser. Wait, then try again.";

/// Work for a tool of our own. It runs beside the other messages and returns the reply.
type Work = Box<dyn FnOnce() -> Value + Send>;

/// The arguments after "mcp": --browser <id> --data <folder> [--headless]. Returns the exit code.
pub fn run(args: Vec<String>) -> Result<i32, String> {
    // On Windows a new process gets every handle that can be inherited. The browser must not get the pipes to the AI
    // app, or the app does not see their end when this program has ended.
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
        let pipes = [
            std::io::stdin().as_raw_handle(),
            std::io::stdout().as_raw_handle(),
            std::io::stderr().as_raw_handle(),
        ];
        for pipe in pipes {
            unsafe { SetHandleInformation(pipe as _, HANDLE_FLAG_INHERIT, 0) };
        }
    }
    let prepared = prepare(&args).and_then(|(manager, id, mut server)| {
        let server = server.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn();
        let server = server
            .map_err(|error| format!("The Playwright MCP server could not start: {error}"))?;
        Ok((manager, id, server))
    });
    match prepared {
        Ok((manager, id, server)) => {
            let input = BufReader::new(std::io::stdin());
            let manager = Arc::new(manager);
            let data = manager.folder().to_path_buf();
            let code = pass(server, input, std::io::stdout(), move |message| {
                handle(&manager, &id, message)
            });
            ask::forget(&data);
            code
        }
        Err(problem) => {
            explain(std::io::stdin().lock(), std::io::stdout(), &problem);
            Err(problem)
        }
    }
}

fn prepare(args: &[String]) -> Result<(Manager, String, Command), String> {
    let value = |name: &str| {
        args.iter()
            .position(|arg| arg == name)
            .and_then(|at| args.get(at + 1))
            .cloned()
    };
    let (Some(id), Some(data)) = (value("--browser"), value("--data")) else {
        return Err("Use: mcp --browser <id> --data <folder>".into());
    };
    let data = std::path::PathBuf::from(data);
    // TABKOALA_BROWSER_PATH comes before the saved path, as in the SDK.
    let program = std::env::var_os("TABKOALA_BROWSER_PATH")
        .filter(|path| !path.is_empty())
        .map(Into::into);
    let program = program.or_else(|| Manager::saved_browser_path(&data));
    let mut manager = Manager::new(data, program);
    manager.quiet = true;
    if args.iter().any(|arg| arg == "--headless") {
        manager.extra_args.push("--headless=new".into());
    }
    let endpoint = manager.endpoint(&id)?;
    let computer = Computer::this();
    let mut server = computer.command(&computer.npx()?);
    server.args(["-y", MCP_PACKAGE, "--cdp-endpoint", &endpoint]);
    Ok((manager, id, server))
}

/// Answers the first request with the reason why nothing works, so that the AI app can show it.
fn explain(input: impl BufRead, mut output: impl Write, problem: &str) {
    for line in input.lines().map_while(Result::ok) {
        let message: Value = serde_json::from_str(&line).unwrap_or_default();
        if !message["id"].is_null() {
            let error = json!({ "code": -32000, "message": problem });
            let _ = writeln!(
                output,
                "{}",
                json!({ "jsonrpc": "2.0", "id": message["id"], "error": error })
            );
            return;
        }
    }
}

/// Writes a whole line while no one else writes.
fn send(output: &Mutex<impl Write>, line: &dyn std::fmt::Display) {
    let mut output = output.lock().unwrap_or_else(|error| error.into_inner());
    let _ = writeln!(output, "{line}").and_then(|()| output.flush());
}

/// What to do with a message from the AI app.
enum Step {
    Forward,
    Reply(Value),
    Later(Work),
}

fn handle(manager: &Arc<Manager>, id: &str, message: &Value) -> Step {
    if message["method"] != "tools/call" {
        return Step::Forward;
    }
    if message["params"]["name"] == ASK {
        let (manager, id, message) = (manager.clone(), id.to_string(), message.clone());
        return Step::Later(Box::new(move || {
            let reason = message["params"]["arguments"]["reason"].as_str();
            let answer = ask_person(&manager, &id, reason.unwrap_or_default());
            result(&message["id"], answer)
        }));
    }
    let waiting = ask::waiting(manager.folder());
    if waiting.iter().any(|request| request.browser == id) {
        return Step::Reply(result(&message["id"], Err(BUSY.into())));
    }
    match manager
        .ensure_started(id)
        .and_then(|()| manager.ensure_page(id))
    {
        Ok(()) => Step::Forward,
        Err(problem) => Step::Reply(result(&message["id"], Err(problem))),
    }
}

/// The reply to a tool call. An error is something the AI can read and act on.
fn result(id: &Value, answer: Result<String, String>) -> Value {
    let failed = answer.is_err();
    let text = answer.unwrap_or_else(|problem| problem);
    let result = json!({ "content": [{ "type": "text", "text": text }], "isError": failed });
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn ask_person(manager: &Manager, id: &str, reason: &str) -> Result<String, String> {
    let words: Vec<&str> = reason
        .split(|c: char| c.is_whitespace() || c.is_control())
        .collect();
    let reason: String = words.join(" ").trim().chars().take(200).collect();
    if reason.is_empty() {
        return Err("Say in one sentence what the person has to do.".into());
    }
    if manager
        .extra_args
        .iter()
        .any(|arg| arg.starts_with("--headless"))
    {
        return Err("This browser has no window, so nobody can act in it.".into());
    }
    manager.ensure_started(id)?;
    manager.ensure_page(id)?;
    let request = ask::put(manager.folder(), id, &reason)?;
    open_manager(manager.folder())?;
    Ok(wait_for_answer(manager.folder(), &request.id, PATIENCE).into())
}

fn wait_for_answer(folder: &Path, id: &str, patience: Duration) -> &'static str {
    const NOBODY: &str = "Nobody answered. Stop, and tell the person what is left to do.";
    let end = Instant::now() + patience;
    loop {
        let Some(request) = ask::read(folder, id) else {
            return NOBODY;
        };
        if request.done.is_some() || ask::expired(&request) {
            ask::remove(folder, id);
            return match request.done {
                Some(true) => "The person says it is done. Look at the page again.",
                Some(false) => {
                    "The person cannot do this now. Stop, and tell them what is left to do."
                }
                None => NOBODY,
            };
        }
        if Instant::now() >= end {
            return "No answer yet. Call ask_user again with the same reason.";
        }
        sleep(Duration::from_millis(250));
    }
}

/// Starts the Manager, which shows the request, if it is not running.
fn open_manager(folder: &Path) -> Result<(), String> {
    if ask::manager_lock(folder).is_none() {
        return Ok(());
    }
    let program = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut command = Command::new(program);
    command
        .arg("--asked")
        .arg(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "linux")]
    crate::browsers::add_session(&mut command, folder);
    // An AI app that ends its own group of processes must not take the Manager along.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    command
        .spawn()
        .map(drop)
        .map_err(|error| format!("TabKoala Manager could not start: {error}"))
}

/// Adds our own tool to the list of the server.
fn with_our_tools(line: String) -> String {
    // Other replies can be large, such as pictures, and are not read.
    if !line.contains("\"tools\"") {
        return line;
    }
    let Ok(mut message) = serde_json::from_str::<Value>(&line) else {
        return line;
    };
    let Some(tools) = message
        .pointer_mut("/result/tools")
        .and_then(Value::as_array_mut)
    else {
        return line;
    };
    tools.push(json!({
        "name": ASK,
        "description": "Ask the person at this computer to do something in the browser that you cannot do: sign in, \
            solve a captcha or enter a code. The window comes to the front and this returns when they are done. They \
            type passwords and codes there. Never ask for one. Use this instead of giving up.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "reason": { "type": "string", "description": "One sentence saying what they have to do." },
            },
            "required": ["reason"],
        },
    }));
    message.to_string()
}

/// Passes lines between the AI app and the server until the server ends, and returns its exit code.
fn pass(
    mut server: Child,
    client: impl BufRead + Send + 'static,
    output: impl Write + Send + 'static,
    mut handle: impl FnMut(&Value) -> Step + Send + 'static,
) -> Result<i32, String> {
    const NO_PIPE: &str = "The Playwright MCP server has no input or output.";
    let mut input = server.stdin.take().ok_or(NO_PIPE)?;
    let replies = BufReader::new(server.stdout.take().ok_or(NO_PIPE)?);
    // All threads write whole lines, so that the replies do not mix.
    let output = Arc::new(Mutex::new(output));
    let own = output.clone();
    // Nobody waits for this thread: it may still be reading when the server has ended.
    spawn(move || {
        for line in client.lines().map_while(Result::ok) {
            match handle(&serde_json::from_str(&line).unwrap_or_default()) {
                Step::Reply(reply) => send(&own, &reply),
                Step::Later(work) => {
                    let own = own.clone();
                    spawn(move || send(&own, &work()));
                }
                Step::Forward => {
                    if writeln!(input, "{line}")
                        .and_then(|()| input.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
        // The browser stays open: other AI sessions may use it.
    });
    for line in replies.lines().map_while(Result::ok) {
        send(&output, &with_our_tools(line));
    }
    let status = server.wait().map_err(|error| error.to_string())?;
    Ok(status.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browsers::tests::Folder;

    #[test]
    fn starts_the_browser_only_for_a_tool_and_tells_the_ai_why_it_cannot() {
        let folder = Folder::new();
        let manager = Arc::new(Manager::new(folder.0.clone(), None));
        for other in [json!({ "id": 1, "method": "initialize" }), json!(null)] {
            assert!(matches!(handle(&manager, "a1", &other), Step::Forward));
        }
        let call = json!({ "id": "a", "method": "tools/call" });
        let text = |step| match step {
            Step::Reply(reply) => reply["result"]["content"][0]["text"].clone(),
            _ => panic!("no reply"),
        };
        assert_ne!(text(handle(&manager, "a1", &call)), BUSY);
        ask::put(&folder.0, "a1", "Sign in").unwrap();
        assert_eq!(text(handle(&manager, "a1", &call)), BUSY);
    }

    #[test]
    fn waits_for_the_person_and_passes_the_answer_on() {
        let folder = Folder::new();
        let id = ask::put(&folder.0, "a1", "Sign in").unwrap().id;
        let wait = || wait_for_answer(&folder.0, &id, Duration::ZERO);
        assert!(wait().starts_with("No answer yet"));
        ask::answer(&folder.0, &id, true).unwrap();
        assert!(wait().starts_with("The person says it is done"));
        assert!(wait().starts_with("Nobody answered"));
    }

    #[test]
    fn adds_its_tool_to_the_list_of_the_server() {
        let line = r#"{"id":1,"result":{"tools":[{"name":"browser_click"}]}}"#;
        let with: Value = serde_json::from_str(&with_our_tools(line.into())).unwrap();
        assert_eq!(with["result"]["tools"][1]["name"], ASK);
        let other = r#"{"id":2,"result":{"content":[{"text":"tools"}]}}"#;
        assert_eq!(with_our_tools(other.into()), other);
    }

    #[test]
    fn answers_the_first_request_with_why_it_cannot_start() {
        let input = "{\"method\":\"note\"}\n{\"id\":7,\"method\":\"initialize\"}\n";
        let mut output = Vec::new();
        explain(input.as_bytes(), &mut output, "no Node.js");
        let reply: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(
            (reply["id"].as_i64(), reply["error"]["message"].as_str()),
            (Some(7), Some("no Node.js"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn ends_with_the_server_while_the_ai_app_is_still_there() {
        let server = Command::new("sh")
            .args(["-c", "exit 3"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // The AI app keeps its end open and sends nothing.
        let (read, _write) = std::io::pipe().unwrap();
        assert_eq!(
            pass(server, BufReader::new(read), Vec::new(), |_| Step::Forward).unwrap(),
            3
        );
    }
}
