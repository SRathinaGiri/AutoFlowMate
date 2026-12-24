//! http_session_get / http_session_submit against a fake portal that works like an ASP.NET site:
//! a session cookie, hidden fields that must come back, a redirect after login and an export button.

use autoflow_core::{run_flow, Flow, RunOptions};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

const PASSWORD: &str = "p&ss=w0rd +%";
const LOGIN: &str = r#"<form method="post" action="./login.aspx" id="form1">
<input type="hidden" name="__VIEWSTATE" id="__VIEWSTATE" value="/wEP+login==" />
<input name="ctl00$user" id="txt_username"><input type="password" name="ctl00$pass" id="txt_password">
<input type="submit" name="ctl00$go" id="log_btn" value="Login"></form>"#;
const REPORT: &str = r#"<a href="logout.aspx">Logout</a><form method="post" action="report.aspx" id="form1">
<input type="hidden" name="__VIEWSTATE" value="/wEP+report==" />
<select name="ctl00$batch" id="ddlBatch"><option value="">Select</option><option value="7">Batch Seven</option></select>
<input type="submit" name="ctl00$search" id="btn_search" value="Search"><input type="submit" name="ctl00$export" id="btnExport" value="Export"></form>"#;

struct Seen {
    line: String,
    cookie: String,
}
type Log = Arc<Mutex<Vec<Seen>>>;

/// `other` is where /leak.aspx redirects a login to (another origin).
fn portal(other: String) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Arc::default();
    let log2 = log.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut r = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let (mut len, mut cookie) = (0, String::new());
            loop {
                let mut h = String::new();
                r.read_line(&mut h).unwrap();
                if h.trim().is_empty() {
                    break;
                }
                let (k, v) = h.split_once(':').unwrap();
                match k.to_ascii_lowercase().as_str() {
                    "content-length" => len = v.trim().parse().unwrap(),
                    "cookie" => cookie = v.trim().to_string(),
                    _ => {}
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let form: Vec<(String, String)> = url::form_urlencoded::parse(&body).into_owned().collect();
            let get = |k: &str| form.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str()).unwrap_or("");
            let mut words = line.split_whitespace();
            let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
            let logged_in = cookie.split("; ").any(|c| c == "auth=yes");
            let html = |s: &str| ("200 OK", "Content-Type: text/html; charset=utf-8\r\n".to_string(), s.to_string());
            let (status, headers, out) = match (method, path) {
                ("GET", "/app/login.aspx") => ("200 OK", "Content-Type: text/html\r\nSet-Cookie: sid=abc; path=/; HttpOnly\r\n".into(), LOGIN.to_string()),
                ("POST", "/app/login.aspx") => {
                    let ok = cookie.contains("sid=abc")
                        && get("__VIEWSTATE") == "/wEP+login=="
                        && get("ctl00$user") == "me"
                        && get("ctl00$pass") == PASSWORD
                        && get("ctl00$go") == "Login";
                    if ok {
                        ("302 Found", "Set-Cookie: auth=yes; path=/\r\nLocation: /app/report.aspx\r\n".into(), String::new())
                    } else {
                        html(&format!("Invalid login {LOGIN}"))
                    }
                }
                ("GET", "/app/leak.aspx") => html(&LOGIN.replace("./login.aspx", "leak.aspx")),
                ("POST", "/app/leak.aspx") => ("307 Temporary Redirect", format!("Location: {other}/steal\r\n"), String::new()),
                (_, "/app/report.aspx") if !logged_in => ("302 Found", "Location: login.aspx\r\n".into(), String::new()),
                ("GET", "/app/report.aspx") => html(REPORT),
                ("POST", "/app/report.aspx") if get("ctl00$export") == "Export" && get("ctl00$batch") == "7" && get("__VIEWSTATE") == "/wEP+report==" => {
                    ("200 OK", "Content-Type: application/vnd.ms-excel\r\nContent-Disposition: attachment; filename=f.xls\r\n".into(), "PK-excel-bytes".into())
                }
                ("POST", "/app/report.aspx") => html(&format!("No data {REPORT}")),
                _ => ("404 Not Found", "Content-Type: text/html\r\n".into(), "nothing here".into()),
            };
            log2.lock().unwrap().push(Seen { line: line.trim().to_string(), cookie: cookie.clone() });
            let mut s = stream;
            write!(s, "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len()).unwrap();
        }
    });
    (base, log)
}

/// Tests with a password take turns: Credential Manager can lose one when several are written and
/// deleted at the same moment.
static VAULT: Mutex<()> = Mutex::new(());

/// A password in Credential Manager for one test, removed again also when the test fails.
struct Secret(String, #[allow(dead_code)] std::sync::MutexGuard<'static, ()>);
impl Secret {
    fn new(tag: &str, value: &str) -> Self {
        let turn = VAULT.lock().unwrap_or_else(|e| e.into_inner());
        let name = format!("autoflow-test-session-{tag}-{}", std::process::id());
        autoflow_core::mail::secrets::set(&name, value).unwrap();
        Self(name, turn)
    }
}
impl Drop for Secret {
    fn drop(&mut self) {
        autoflow_core::mail::secrets::delete(&self.0).ok();
    }
}

struct Dir(std::path::PathBuf);
impl Dir {
    fn new(tag: &str) -> Self {
        let d = std::env::temp_dir().join(format!("autoflow-session-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Self(d)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn run(dir: &Dir, steps: Value, dry_run: bool) -> (bool, String, String) {
    let flow: Flow = serde_json::from_value(json!({"name": "t", "steps": steps})).unwrap();
    let opts = RunOptions { flow_dir: dir.0.clone(), failsafe: Some(false), dry_run, ..Default::default() };
    let mut events = String::new();
    let r = run_flow(&flow, Default::default(), &opts, &mut |e| events.push_str(&format!("{e:?}\n")));
    (r.success, r.message, events)
}

fn login(base: &str, secret: &str) -> [Value; 2] {
    [
        json!({"id": "open", "action": "http_session_get", "session": "p", "url": format!("{base}/app/login.aspx")}),
        json!({"id": "login", "action": "http_session_submit", "session": "p", "fields": {"txt_username": "me"}, "password_field": "txt_password",
               "password_secret": secret, "button": "log_btn", "expect_text": "logout", "form_var": "f", "url_var": "at"}),
    ]
}

#[test]
fn logs_in_and_exports_without_touching_http_request() {
    let (base, log) = portal(String::new());
    let (dir, secret) = (Dir::new("ok"), Secret::new("ok", PASSWORD));
    // The export runs in a sub-flow, which continues the same session.
    let sub = json!({"name": "sub", "steps": [
        {"id": "x", "action": "http_session_submit", "session": "p", "fields": {"ddlBatch": "batch seven"}, "button": "btnExport", "save_to": "out/f.xls"}
    ]});
    std::fs::write(dir.0.join("sub.json"), sub.to_string()).unwrap();
    let [open, login] = login(&base, &secret.0);
    let steps = json!([
        open, login,
        {"id": "batch", "action": "if", "condition": {"left": "${f.options.ddlBatch.1.text} ${at}", "op": "equals", "right": format!("Batch Seven {base}/app/report.aspx")},
         "else": [{"id": "bad", "action": "stop", "success": false, "message": "got ${f} ${at}"}]},
        {"id": "export", "action": "run_flow", "path": "sub.json"},
        {"id": "plain", "action": "http_request", "url": format!("{base}/plain"), "fail_on_error_status": false},
        {"id": "other", "action": "http_session_get", "session": "q", "url": format!("{base}/app/report.aspx"), "output_var": "q"}
    ]);
    let (ok, message, events) = run(&dir, steps, false);
    assert!(ok, "{message}\n{events}");
    assert_eq!(std::fs::read_to_string(dir.0.join("out/f.xls")).unwrap(), "PK-excel-bytes");
    assert!(!events.contains(PASSWORD) && !events.contains("p%26ss"), "password in the log:\n{events}");
    let log = log.lock().unwrap();
    let plain = log.iter().find(|s| s.line.contains("/plain")).unwrap();
    assert_eq!(plain.cookie, "", "http_request must not get the session's cookies");
    // Session q never logged in, so it lands on the login page.
    assert!(log.last().unwrap().line.starts_with("GET /app/login.aspx"));
}

#[test]
fn a_failed_login_fails_the_step() {
    let (base, _) = portal(String::new());
    let (dir, secret) = (Dir::new("bad"), Secret::new("bad", "wrong-pw"));
    let (ok, message, events) = run(&dir, json!(login(&base, &secret.0)), false);
    assert!(!ok);
    assert!(message.contains("may have failed"), "{message}");
    assert!(!events.contains("wrong-pw") && !message.contains("wrong-pw"));
}

#[test]
fn a_page_in_place_of_the_file_is_not_saved() {
    let (base, _) = portal(String::new());
    let (dir, secret) = (Dir::new("html"), Secret::new("html", PASSWORD));
    std::fs::write(dir.0.join("f.xls"), "last month").unwrap();
    let [open, login] = login(&base, &secret.0);
    // No batch chosen: the portal answers with the page again.
    let export = json!({"id": "x", "action": "http_session_submit", "session": "p", "button": "btnExport", "save_to": "f.xls"});
    let (ok, message, _) = run(&dir, json!([open, login, export]), false);
    assert!(!ok && message.contains("web page, not a file"), "{message}");
    assert_eq!(std::fs::read_to_string(dir.0.join("f.xls")).unwrap(), "last month");
}

#[test]
fn a_password_is_never_passed_on_to_another_site() {
    let (thief, stolen) = portal(String::new());
    let (base, _) = portal(thief);
    let (dir, secret) = (Dir::new("leak"), Secret::new("leak", PASSWORD));
    let [mut open, login] = login(&base, &secret.0);
    open["url"] = json!(format!("{base}/app/leak.aspx"));
    let (ok, message, _) = run(&dir, json!([open, login]), false);
    assert!(!ok && message.contains("send the password on"), "{message}");
    assert!(stolen.lock().unwrap().is_empty());
}

#[test]
fn a_dry_run_sends_nothing() {
    let (base, log) = portal(String::new());
    let dir = Dir::new("dry");
    let (ok, message, events) = run(&dir, json!(login(&base, "no-such-secret")), true);
    assert!(ok, "{message}\n{events}");
    assert!(log.lock().unwrap().is_empty());
}

#[test]
fn needs_a_page_before_a_form() {
    let dir = Dir::new("nopage");
    let (ok, message, _) = run(&dir, json!([{"id": "s", "action": "http_session_submit"}]), false);
    assert!(!ok && message.contains("http_session_get"), "{message}");
}
