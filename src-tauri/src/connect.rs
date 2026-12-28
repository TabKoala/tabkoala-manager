//! Connect mode: what an AI app starts. It passes messages to the Playwright MCP server, and starts the browser when
//! the first tool is used. It adds two tools of its own, to ask the person at the
//! computer for help and to say that a task is finished, and keeps a record of what was done.

use crate::apps::{Computer, MCP_PACKAGE};
use crate::ask;
use crate::browsers::Manager;
use crate::proof::{self, Recorder};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};

const ASK: &str = "ask_user";
const FINISH: &str = "finish_task";
/// Shorter than the time AI apps give a tool.
const PATIENCE: Duration = Duration::from_secs(45);
/// How long the Manager may take to start. It is part of the patience.
const MANAGER_START: Duration = Duration::from_secs(30);
/// What the Manager that connect mode starts prints, in the data folder.
pub const MANAGER_LOG: &str = "manager.log";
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
            let recorder = Arc::new(Mutex::new(Recorder::new(proof::folder(&data, &id)?)));
            let replies = recorder.clone();
            let code = pass(
                server,
                input,
                std::io::stdout(),
                move |message| handle(&manager, &id, &recorder, message),
                move |line| locked(&replies).reply(line),
            );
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

fn locked<T>(shared: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(|error| error.into_inner())
}

fn handle(
    manager: &Arc<Manager>,
    id: &str,
    recorder: &Arc<Mutex<Recorder>>,
    message: &Value,
) -> Step {
    if message["method"] != "tools/call" {
        return Step::Forward;
    }
    let tool = message["params"]["name"].as_str().unwrap_or_default();
    if tool == FINISH {
        let (manager, id, message) = (manager.clone(), id.to_string(), message.clone());
        let recorder = recorder.clone();
        return Step::Later(Box::new(move || {
            result(
                &message["id"],
                finish(&manager, &id, &mut locked(&recorder)),
            )
        }));
    }
    if tool == ASK {
        locked(recorder).call(&Value::Null, ASK);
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
        Ok(()) => {
            // Any other name is not a tool of the server, and could be any text.
            if tool.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
                locked(recorder).call(&message["id"], tool);
            }
            Step::Forward
        }
        Err(problem) => Step::Reply(result(&message["id"], Err(problem))),
    }
}

/// Ends the record of this task, with a picture of the browser unless the user turned that off.
fn finish(manager: &Manager, id: &str, recorder: &mut Recorder) -> Result<String, String> {
    let picture = if manager.settings(id)?.screenshots == "off" {
        None
    } else {
        manager.picture(id, &recorder.last)
    };
    if !recorder.finish(picture) {
        return Err("There is nothing to record yet.".into());
    }
    Ok("Saved. The person can open the record in TabKoala Manager.".into())
}

/// The reply to a tool call. An error is something the AI can read and act on.
fn result(id: &Value, answer: Result<String, String>) -> Value {
    let failed = answer.is_err();
    let text = answer.unwrap_or_else(|problem| problem);
    let result = json!({ "content": [{ "type": "text", "text": text }], "isError": failed });
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn ask_person(manager: &Arc<Manager>, id: &str, reason: &str) -> Result<String, String> {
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
    // The AI app gives the whole call a limit, so the clock runs while the browser and the Manager start too.
    let start = Instant::now();
    let (owner, id) = (manager.clone(), id.to_string());
    let request = within(PATIENCE, move || put_question(&owner, &id, &reason));
    let Some(request) = request else {
        return Ok(
            "The browser is not ready yet. Call ask_user again with the same reason.".into(),
        );
    };
    let patience = PATIENCE.saturating_sub(start.elapsed());
    Ok(wait_for_answer(manager.folder(), &request?, patience).into())
}

/// Shows the question to the person, with the browser to act in. Returns the id of the request.
fn put_question(manager: &Manager, id: &str, reason: &str) -> Result<String, String> {
    manager.ensure_started(id)?;
    manager.ensure_page(id)?;
    let request = ask::put(manager.folder(), id, reason)?;
    // Without the Manager nobody sees the question, and it would only block the browser.
    open_manager(manager.folder()).inspect_err(|_| ask::remove(manager.folder(), &request.id))?;
    Ok(request.id)
}

/// Runs the work and waits for its result for this long. The work goes on if it takes longer.
fn within<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (done, result) = std::sync::mpsc::channel();
    spawn(move || done.send(work()));
    result.recv_timeout(limit).ok()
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

/// Starts the Manager, which shows the request, if it is not running. Returns when it runs.
fn open_manager(folder: &Path) -> Result<(), String> {
    if ask::manager_lock(folder).is_none() {
        return Ok(());
    }
    let log = folder.join(MANAGER_LOG);
    let failed =
        |why: String| format!("TabKoala Manager could not start, so nobody was asked: {why}");
    let program = std::env::current_exe().map_err(|error| failed(error.to_string()))?;
    let errors = std::fs::File::create(&log).map_err(|error| failed(error.to_string()))?;
    let mut command = Command::new(program);
    command
        .arg("--asked")
        .arg(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(errors);
    // WebView2 cannot open a folder that other processes still hold, as those of a Manager that was closed a moment
    // ago can. This Manager stores nothing there, so it has a folder of its own.
    #[cfg(windows)]
    command.env("WEBVIEW2_USER_DATA_FOLDER", folder.join("webview"));
    #[cfg(target_os = "linux")]
    crate::browsers::add_session(&mut command, folder);
    // An AI app that ends its own group of processes must not take the Manager along.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let child = command.spawn().map_err(|error| failed(error.to_string()))?;
    started(folder, child, MANAGER_START).map_err(|why| {
        let said = std::fs::read_to_string(&log).unwrap_or_default();
        let said: Vec<_> = said.trim().lines().rev().take(5).collect();
        let said = said.into_iter().rev().collect::<Vec<_>>().join(" / ");
        failed(format!("{why}. It printed: {said}"))
    })
}

/// Waits until the Manager holds its lock.
fn started(folder: &Path, mut child: Child, limit: Duration) -> Result<(), String> {
    let end = Instant::now() + limit;
    while ask::manager_lock(folder).is_some() {
        match child.try_wait() {
            Ok(Some(status)) => return Err(format!("it ended at once ({status})")),
            Err(error) => return Err(error.to_string()),
            Ok(None) if Instant::now() >= end => {
                return Err(format!("it was not ready after {} s", limit.as_secs()));
            }
            Ok(None) => sleep(Duration::from_millis(200)),
        }
    }
    Ok(())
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
    tools.push(json!({
        "name": FINISH,
        "description": "Call this once when the task is done, with the result on the screen. TabKoala saves a \
            screenshot, the address and the steps taken, so that the person can check the work.",
        "inputSchema": { "type": "object", "properties": {} },
    }));
    message.to_string()
}

/// Passes lines between the AI app and the server until the server ends, and returns its exit code.
fn pass(
    mut server: Child,
    client: impl BufRead + Send + 'static,
    output: impl Write + Send + 'static,
    mut handle: impl FnMut(&Value) -> Step + Send + 'static,
    mut watch: impl FnMut(&str),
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
        watch(&line);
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
        let recorder = Arc::new(Mutex::new(Recorder::new(folder.0.join("proof"))));
        for other in [json!({ "id": 1, "method": "initialize" }), json!(null)] {
            assert!(matches!(
                handle(&manager, "a1", &recorder, &other),
                Step::Forward
            ));
        }
        let call = json!({ "id": "a", "method": "tools/call" });
        let text = |step| match step {
            Step::Reply(reply) => reply["result"]["content"][0]["text"].clone(),
            _ => panic!("no reply"),
        };
        assert_ne!(text(handle(&manager, "a1", &recorder, &call)), BUSY);
        ask::put(&folder.0, "a1", "Sign in").unwrap();
        assert_eq!(text(handle(&manager, "a1", &recorder, &call)), BUSY);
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

    #[cfg(unix)]
    #[test]
    fn says_when_the_manager_ends_instead_of_starting() {
        let folder = Folder::new();
        let child = Command::new("sh").args(["-c", "exit 3"]).spawn().unwrap();
        let problem = started(&folder.0, child, Duration::from_secs(20)).unwrap_err();
        assert!(problem.contains("ended at once"), "{problem}");
    }

    #[test]
    fn stops_waiting_for_slow_work() {
        assert_eq!(within(Duration::from_secs(20), || 1), Some(1));
        let (_never, wait) = std::sync::mpsc::channel::<()>();
        assert_eq!(within(Duration::ZERO, move || wait.recv()), None);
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
            pass(
                server,
                BufReader::new(read),
                Vec::new(),
                |_| Step::Forward,
                |_| {}
            )
            .unwrap(),
            3
        );
    }
}
