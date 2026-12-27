//! Connect mode: what an AI app starts. It passes messages to the Playwright MCP server, and starts the browser when
//! the first tool is used.

use crate::apps::{Computer, MCP_PACKAGE};
use crate::browsers::Manager;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::spawn;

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
            pass(server, input, std::io::stdout(), move || {
                manager.ensure_started(&id)?;
                manager.ensure_page(&id)
            })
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

/// Passes lines between the AI app and the server until the server ends, and returns its exit code.
fn pass(
    mut server: Child,
    client: impl BufRead + Send + 'static,
    output: impl Write + Send + 'static,
    mut start: impl FnMut() -> Result<(), String> + Send + 'static,
) -> Result<i32, String> {
    const NO_PIPE: &str = "The Playwright MCP server has no input or output.";
    let mut input = server.stdin.take().ok_or(NO_PIPE)?;
    let replies = BufReader::new(server.stdout.take().ok_or(NO_PIPE)?);
    // Both threads write whole lines, so that the replies do not mix.
    let output = Arc::new(Mutex::new(output));
    let own = output.clone();
    // Nobody waits for this thread: it may still be reading when the server has ended.
    spawn(move || {
        for line in client.lines().map_while(Result::ok) {
            if let Some(reply) = refusal(&line, &mut start) {
                send(&own, &reply);
            } else if writeln!(input, "{line}")
                .and_then(|()| input.flush())
                .is_err()
            {
                break;
            }
        }
        // The browser stays open: other AI sessions may use it.
    });
    for line in replies.lines().map_while(Result::ok) {
        send(&output, &line);
    }
    let status = server.wait().map_err(|error| error.to_string())?;
    Ok(status.code().unwrap_or(1))
}

/// Before a tool is used the browser has to run. If it cannot, this is the answer for the AI.
fn refusal(line: &str, start: impl FnOnce() -> Result<(), String>) -> Option<Value> {
    let message: Value = serde_json::from_str(line).unwrap_or_default();
    if message["method"] != "tools/call" {
        return None;
    }
    let problem = start().err()?;
    let result = json!({ "content": [{ "type": "text", "text": problem }], "isError": true });
    Some(json!({ "jsonrpc": "2.0", "id": message["id"], "result": result }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_the_browser_only_for_a_tool_and_tells_the_ai_why_it_cannot() {
        for other in [
            r#"{"id":1,"method":"initialize"}"#,
            r#"{"id":2,"method":"tools/list"}"#,
            "not json",
        ] {
            assert!(refusal(other, || panic!("started")).is_none());
        }
        let call = r#"{"jsonrpc":"2.0","id":"a","method":"tools/call"}"#;
        assert!(refusal(call, || Ok(())).is_none());
        let reply = refusal(call, || Err("no browser".into())).unwrap();
        assert_eq!(reply["id"], "a");
        assert_eq!(reply["result"]["isError"], true);
        assert_eq!(reply["result"]["content"][0]["text"], "no browser");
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
            pass(server, BufReader::new(read), Vec::new(), || Ok(())).unwrap(),
            3
        );
    }
}
