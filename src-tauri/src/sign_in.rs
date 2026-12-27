//! The command-line sign-in of the TabKoala server. The key file is the one the SDK uses.

use crate::browsers::write_private;
use serde_json::{Value, json};
use std::{path::Path, thread::sleep, time::Duration};
use tauri::Url;

/// Returns when the key is saved, or without a key once `wanted` returns false.
pub fn sign_in(
    api: &str,
    key_file: &Path,
    show: impl FnOnce(&str, &str) -> Result<(), String>,
    wanted: impl Fn() -> bool,
) -> Result<(), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into();
    let post = |route: &str, body: Value| -> Result<Value, String> {
        let mut reply = agent
            .post(format!("{api}{route}"))
            .send_json(body)
            .map_err(|error| error.to_string())?;
        reply
            .body_mut()
            .read_json()
            .map_err(|_| "unexpected reply".into())
    };

    let start = post("/auth/device/code", json!({ "client_id": "tabkoala-cli" }))?;
    let text = |name: &str| {
        start[name]
            .as_str()
            .ok_or(start["error"].as_str().unwrap_or("unexpected reply"))
    };
    let (device_code, page) = (text("device_code")?, text("verification_uri_complete")?);
    let origin = |url: &str| {
        Url::parse(url)
            .map(|url| url.origin())
            .map_err(|error| error.to_string())
    };
    if origin(page)? != origin(api)? {
        return Err("unexpected sign-in address".into());
    }
    // A page must not open after Cancel.
    if !wanted() {
        return Ok(());
    }
    show(text("user_code")?, page)?;

    let mut wait = start["interval"].as_f64().unwrap_or(5.0);
    loop {
        sleep(Duration::from_secs_f64(wait.clamp(0.0, 60.0)));
        if !wanted() {
            return Ok(());
        }
        let reply = post("/v1/login", json!({ "device_code": device_code }))?;
        // The server gives the key once and has already replaced the old one, so save it even after a late Cancel.
        if let Some(key) = reply["key"].as_str() {
            return write_private(key_file, format!("{key}\n").as_bytes());
        }
        match reply["error"].as_str() {
            Some("authorization_pending") => {}
            Some("slow_down") => wait += 5.0,
            Some("access_denied") => return Err("you chose Cancel".into()),
            Some("expired_token") => return Err("the code expired".into()),
            other => return Err(other.unwrap_or("unexpected reply").into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browsers::tests::Folder;
    use std::io::{Read, Write};
    use std::{cell::Cell, fs, net::TcpListener, thread};

    /// Answers one sign-in: a code, one pending reply, then `last`.
    fn server(last: &'static str, page: Option<&'static str>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let page = page.map_or(format!("{base}/device?user_code=ABCD2345"), Into::into);
        thread::spawn(move || {
            let mut polls = 0;
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = String::new();
                let input: Value = loop {
                    let mut part = [0; 2048];
                    let size = stream.read(&mut part).unwrap();
                    assert!(size > 0, "{request}");
                    request += std::str::from_utf8(&part[..size]).unwrap();
                    let body = request.split_once("\r\n\r\n").map_or("", |(_, body)| body);
                    if let Ok(input) = serde_json::from_str(body) {
                        break input;
                    }
                };
                let body = if request.starts_with("POST /auth/device/code ") {
                    assert_eq!(input, json!({ "client_id": "tabkoala-cli" }));
                    json!({ "device_code": "secret", "user_code": "ABCD2345", "verification_uri_complete": page, "interval": 0.01 }).to_string()
                } else {
                    assert!(request.starts_with("POST /v1/login "));
                    assert_eq!(input, json!({ "device_code": "secret" }));
                    polls += 1;
                    if polls == 1 {
                        r#"{"error":"authorization_pending"}"#.into()
                    } else {
                        last.into()
                    }
                };
                let status = if body.contains("error") {
                    "400 Bad Request"
                } else {
                    "200 OK"
                };
                write!(stream, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        base
    }

    #[test]
    fn saves_the_key_for_this_user_only() {
        let folder = Folder::new();
        let file = folder.0.join(".tabkoala/key");
        fs::create_dir(file.parent().unwrap()).unwrap();
        fs::write(&file, "old").unwrap();
        let shown = Cell::new(false);
        let api = server(r#"{"key":"tk_1"}"#, None);
        sign_in(
            &api,
            &file,
            |code, page| {
                shown.set(code == "ABCD2345" && page.starts_with(&api));
                Ok(())
            },
            || true,
        )
        .unwrap();
        assert!(shown.get());
        assert_eq!(fs::read_to_string(&file).unwrap(), "tk_1\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn reports_why_it_failed_and_saves_nothing() {
        let folder = Folder::new();
        let file = folder.0.join("key");
        for (reply, page, message) in [
            (r#"{"error":"access_denied"}"#, None, "you chose Cancel"),
            (r#"{"error":"expired_token"}"#, None, "the code expired"),
            (r#"{"error":"account_blocked"}"#, None, "account_blocked"),
            ("<html>", None, "unexpected reply"),
            (
                "{}",
                Some("https://example.com/device"),
                "unexpected sign-in address",
            ),
        ] {
            assert_eq!(
                sign_in(&server(reply, page), &file, |_, _| Ok(()), || true).unwrap_err(),
                message
            );
        }
        assert!(!file.exists());
    }

    #[test]
    fn stops_when_cancelled_here() {
        let folder = Folder::new();
        let file = folder.0.join("key");
        sign_in(
            &server(r#"{"key":"tk_1"}"#, None),
            &file,
            |_, _| panic!("a page was opened after Cancel"),
            || false,
        )
        .unwrap();
        assert!(!file.exists());
    }
}
