//! Web sites with a login, without a browser: `http_session_get` and `http_session_submit`.
//!
//! A session keeps the cookies and the last page, like a browser tab. Submitting starts from the
//! form on that page, so hidden fields (ASP.NET's `__VIEWSTATE`, anti-forgery tokens) go back to
//! the server by themselves. No JavaScript runs.
//!
//! This is separate from `http::send` on purpose: `http_request` and the AI providers keep no
//! cookies and don't use anything in here.

use anyhow::{anyhow, bail, Context as _, Result};
use cookie_store::{CookieStore, RawCookie};
use html5gum::{DefaultEmitter, Token, Tokenizer};
use serde_json::{json, Map, Value};
use std::time::{Duration, Instant};
use url::Url;

/// Largest response body read into memory (downloads included).
const MAX_BODY: u64 = 512 * 1024 * 1024;
const MAX_REDIRECTS: usize = 10;

// ------------------------------------------------------------------ forms

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Choice {
    pub value: String,
    pub text: String,
    selected: bool,
    disabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Field {
    pub name: String,
    pub id: String,
    /// text, password, hidden, checkbox, radio, submit, image, button, reset, file, select, textarea...
    pub kind: String,
    pub value: String,
    checked: bool,
    disabled: bool,
    multiple: bool,
    pub choices: Vec<Choice>,
    /// The `form` attribute: the control belongs to the form with this id.
    owner: String,
}

impl Field {
    fn is(&self, key: &str) -> bool {
        !key.is_empty() && (self.name == key || self.id == key)
    }

    fn is_submit(&self) -> bool {
        matches!(self.kind.as_str(), "submit" | "image")
    }

    fn is_button(&self) -> bool {
        self.is_submit() || matches!(self.kind.as_str(), "button" | "reset")
    }

    /// What a browser sends for this control when nobody touches it.
    fn default_values(&self) -> Vec<String> {
        if self.disabled || self.is_button() {
            return vec![];
        }
        match self.kind.as_str() {
            "file" => vec![],
            "checkbox" | "radio" if !self.checked => vec![],
            "select" => {
                let mut chosen = self.choices.iter().filter(|c| c.selected && !c.disabled).map(|c| c.value.clone());
                if self.multiple {
                    return chosen.collect();
                }
                let first = || self.choices.iter().find(|c| !c.disabled).map(|c| c.value.clone());
                chosen.next_back().or_else(first).into_iter().collect()
            }
            _ => vec![self.value.clone()],
        }
    }

    /// The value for a choice given by its value or by the text people see.
    fn choice(&self, wanted: &str) -> Option<String> {
        let w = wanted.trim();
        let by_value = self.choices.iter().find(|c| c.value == wanted);
        by_value.or_else(|| self.choices.iter().find(|c| c.text.eq_ignore_ascii_case(w))).map(|c| c.value.clone())
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Form {
    pub id: String,
    pub name: String,
    pub action: String,
    pub method: String,
    pub enctype: String,
    pub fields: Vec<Field>,
}

impl Form {
    fn field(&self, key: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == key).or_else(|| self.fields.iter().find(|f| f.is(key)))
    }

    /// The form for a flow variable: current values and the choices of each dropdown.
    /// What is in password boxes is left out.
    pub fn describe(&self) -> Value {
        let (mut fields, mut options) = (Map::new(), Map::new());
        for f in self.fields.iter().filter(|f| !f.name.is_empty() && f.kind != "password") {
            if let Some(v) = f.default_values().into_iter().next() {
                fields.insert(f.name.clone(), json!(v));
            }
            if f.kind == "select" {
                let list: Vec<Value> = f.choices.iter().map(|c| json!({"value": c.value, "text": c.text})).collect();
                // By id too: ASP.NET names contain `$`, ids are what people see in F12.
                for key in [&f.name, &f.id] {
                    if !key.is_empty() {
                        options.insert(key.clone(), json!(list));
                    }
                }
            }
        }
        json!({"id": self.id, "action": self.action, "method": self.method, "fields": fields, "options": options})
    }
}

fn squeeze(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The forms of a page, and its `<base href>`.
pub fn parse_forms(html: &str) -> (Vec<Form>, Option<String>) {
    // Which text belongs to the control being read.
    #[derive(PartialEq)]
    enum In {
        Nothing,
        Option,
        Textarea,
    }
    let mut emitter = DefaultEmitter::default();
    emitter.naively_switch_states(true); // <script>, <style>, <textarea> hold text, not tags
    let mut forms: Vec<Form> = vec![];
    let mut open: Option<usize> = None;
    let mut orphans: Vec<Field> = vec![];
    let mut base = None;
    let mut select: Option<Field> = None;
    let mut area: Option<Field> = None;
    let mut inside = In::Nothing;

    let close_option = |select: &mut Option<Field>| {
        if let Some(c) = select.as_mut().and_then(|s| s.choices.last_mut()) {
            c.text = squeeze(&c.text);
            // No value attribute: the text is the value.
            if c.value == "\0" {
                c.value = c.text.clone();
            }
        }
    };
    let mut add = |forms: &mut Vec<Form>, open: Option<usize>, f: Field| match open {
        Some(i) if f.owner.is_empty() => forms[i].fields.push(f),
        _ => orphans.push(f),
    };

    for token in Tokenizer::new_with_emitter(html, emitter) {
        let Ok(token) = token;
        match token {
            Token::StartTag(t) => {
                let tag = String::from_utf8_lossy(&t.name).into_owned();
                let get = |k: &str| t.attributes.get(k.as_bytes()).map(|v| String::from_utf8_lossy(&v.value).into_owned());
                let has = |k: &str| t.attributes.contains_key(k.as_bytes());
                let text = |k: &str| get(k).unwrap_or_default();
                let field = |kind: String, value: String| Field {
                    name: text("name"),
                    id: text("id"),
                    kind,
                    value,
                    checked: has("checked"),
                    disabled: has("disabled"),
                    multiple: has("multiple"),
                    choices: vec![],
                    owner: text("form"),
                };
                match tag.as_str() {
                    "base" if base.is_none() => base = get("href"),
                    // A form inside a form is ignored, as in browsers.
                    "form" if open.is_none() => {
                        let method = text("method").trim().to_ascii_uppercase();
                        forms.push(Form {
                            id: text("id"),
                            name: text("name"),
                            action: text("action").trim().to_string(),
                            method: if method == "POST" { method } else { "GET".into() },
                            enctype: text("enctype").trim().to_ascii_lowercase(),
                            fields: vec![],
                        });
                        open = Some(forms.len() - 1);
                    }
                    "input" => {
                        let kind = text("type").trim().to_ascii_lowercase();
                        let kind = if kind.is_empty() { "text".to_string() } else { kind };
                        let on = if matches!(kind.as_str(), "checkbox" | "radio") { "on" } else { "" };
                        let value = get("value").unwrap_or_else(|| on.into());
                        add(&mut forms, open, field(kind, value));
                    }
                    "button" => {
                        let kind = text("type").trim().to_ascii_lowercase();
                        let kind = if matches!(kind.as_str(), "button" | "reset") { kind } else { "submit".into() };
                        add(&mut forms, open, field(kind, text("value")));
                    }
                    "select" => select = Some(field("select".into(), String::new())),
                    "option" => {
                        if inside == In::Option {
                            close_option(&mut select);
                        }
                        if let Some(s) = select.as_mut() {
                            s.choices.push(Choice {
                                value: get("value").unwrap_or_else(|| "\0".into()),
                                text: String::new(),
                                selected: has("selected"),
                                disabled: has("disabled"),
                            });
                            inside = In::Option;
                        }
                    }
                    "textarea" => {
                        area = Some(field("textarea".into(), String::new()));
                        inside = In::Textarea;
                    }
                    _ => {}
                }
            }
            Token::String(s) => {
                let s = String::from_utf8_lossy(&s.value);
                match inside {
                    In::Option => {
                        if let Some(c) = select.as_mut().and_then(|f| f.choices.last_mut()) {
                            c.text.push_str(&s);
                        }
                    }
                    In::Textarea => {
                        if let Some(a) = area.as_mut() {
                            a.value.push_str(&s);
                        }
                    }
                    In::Nothing => {}
                }
            }
            Token::EndTag(t) => match &t.name[..] {
                b"form" => open = None,
                b"option" | b"select" => {
                    if inside == In::Option {
                        close_option(&mut select);
                        inside = In::Nothing;
                    }
                    if &t.name[..] == b"select" {
                        if let Some(f) = select.take() {
                            add(&mut forms, open, f);
                        }
                    }
                }
                b"textarea" => {
                    inside = In::Nothing;
                    if let Some(mut f) = area.take() {
                        // The line break right after <textarea> is not part of the text.
                        f.value = f.value.strip_prefix('\n').unwrap_or(&f.value).to_string();
                        add(&mut forms, open, f);
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    for f in orphans {
        if let Some(form) = forms.iter_mut().find(|x| !f.owner.is_empty() && x.id == f.owner) {
            form.fields.push(f);
        }
    }
    (forms, base)
}

/// What the flow fills in.
#[derive(Default)]
pub struct Fill<'a> {
    /// Field name or id -> value. A list sends several values, true/false ticks or clears a
    /// checkbox, null leaves the field out.
    pub fields: &'a [(String, Value)],
    /// Field name or id, and the password for it.
    pub password: Option<(&'a str, &'a str)>,
    /// Name or id of the button to press.
    pub button: &'a str,
}

/// Picks the form: by id, name or number (1 = first). Without one, the first form that has the
/// password box or a filled field, else the first form.
pub fn pick_form<'f>(forms: &'f [Form], wanted: &str, fill: &Fill) -> Result<&'f Form> {
    let wanted = wanted.trim();
    if forms.is_empty() {
        bail!("the page has no form (if a browser shows one, the page builds it with JavaScript: use the browser_* actions)");
    }
    if !wanted.is_empty() {
        let by_name = forms.iter().find(|f| f.id == wanted || f.name == wanted);
        let by_number = || wanted.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).and_then(|n| forms.get(n));
        return by_name.or_else(by_number).ok_or_else(|| {
            let names: Vec<&str> = forms.iter().map(|f| if f.id.is_empty() { f.name.as_str() } else { f.id.as_str() }).collect();
            anyhow!("the page has no form `{wanted}` (it has {}: {})", forms.len(), names.join(", "))
        });
    }
    let has = |f: &&Form, k: &str| f.field(k).is_some();
    let found = match fill.password {
        Some((p, _)) => forms.iter().find(|f| has(f, p)),
        None => forms.iter().find(|f| fill.fields.iter().any(|(k, _)| has(f, k)) || (!fill.button.is_empty() && has(f, fill.button))),
    };
    Ok(found.unwrap_or(&forms[0]))
}

/// The name=value pairs of a form, in the order they are sent.
type Pairs = Vec<(String, String)>;

/// The name=value pairs to send, and remarks for the log.
pub fn form_data(form: &Form, fill: &Fill) -> Result<(Pairs, Vec<String>)> {
    let mut notes = vec![];
    let mut out: Vec<(String, String)> = vec![];
    if let Some((key, _)) = fill.password {
        if form.field(key).is_none_or(|f| f.is_button()) {
            bail!("the form has no field `{key}` for the password; nothing was sent");
        }
    }
    let button = if !fill.button.is_empty() {
        let b = form.fields.iter().find(|f| f.is_button() && f.is(fill.button));
        match b {
            Some(b) if b.is_submit() => Some(b),
            Some(_) => bail!("`{}` is a script button, not a submit button; on ASP.NET pages set the field __EVENTTARGET to its name instead", fill.button),
            None => bail!("the form has no button `{}`", fill.button),
        }
    } else if fill.fields.iter().any(|(k, _)| k == "__EVENTTARGET") {
        None
    } else {
        // With a single submit button there is no doubt which one a person would press.
        let mut submits = form.fields.iter().filter(|f| f.is_submit() && !f.name.is_empty());
        submits.next().filter(|_| submits.next().is_none())
    };

    let mut used = vec![false; fill.fields.len()];
    for f in &form.fields {
        if f.is_button() {
            if button.is_some_and(|b| std::ptr::eq(b, f)) && !f.name.is_empty() {
                if f.kind == "image" {
                    out.push((format!("{}.x", f.name), "1".into()));
                    out.push((format!("{}.y", f.name), "1".into()));
                } else {
                    out.push((f.name.clone(), f.value.clone()));
                }
            }
            continue;
        }
        if let Some((key, password)) = fill.password {
            if form.field(key).is_some_and(|p| std::ptr::eq(p, f)) {
                let name = if f.name.is_empty() { &f.id } else { &f.name };
                out.push((name.clone(), password.to_string()));
                continue;
            }
        }
        if f.name.is_empty() {
            if let Some(i) = fill.fields.iter().position(|(k, _)| f.is(k)) {
                bail!("the form field `{}` has no name, so a browser would not send it", fill.fields[i].0);
            }
            continue;
        }
        let by_name = fill.fields.iter().position(|(k, _)| *k == f.name);
        let Some(i) = by_name.or_else(|| fill.fields.iter().position(|(k, _)| f.is(k))) else {
            out.extend(f.default_values().into_iter().map(|v| (f.name.clone(), v)));
            continue;
        };
        // Several radio buttons or boxes share a name: the value is sent once.
        if std::mem::replace(&mut used[i], true) {
            continue;
        }
        let one = |v: &Value| -> Option<String> {
            match v {
                Value::Null => None,
                Value::Bool(b) if matches!(f.kind.as_str(), "checkbox" | "radio") => b.then(|| f.value.clone()),
                v => Some(crate::vars::to_text(v)),
            }
        };
        let given = match &fill.fields[i].1 {
            Value::Array(a) => a.iter().filter_map(one).collect(),
            v => one(v).into_iter().collect::<Vec<_>>(),
        };
        for v in given {
            let v = if f.kind == "select" {
                f.choice(&v).unwrap_or_else(|| {
                    notes.push(format!("`{}` has no choice \"{v}\"; it was sent anyway", fill.fields[i].0));
                    v
                })
            } else {
                v
            };
            out.push((f.name.clone(), v));
        }
    }
    for ((k, v), _) in fill.fields.iter().zip(&used).filter(|(_, u)| !**u) {
        if form.fields.iter().any(|f| f.is_button() && f.is(k)) {
            bail!("`{k}` is a button; put it in \"button\", not in \"fields\"");
        }
        // Scripts often add fields such as __EVENTTARGET, so extra ones are allowed.
        if !k.starts_with("__") {
            notes.push(format!("the form has no field `{k}`; it was sent anyway"));
        }
        match v {
            Value::Null => {}
            Value::Array(a) => out.extend(a.iter().map(|x| (k.clone(), crate::vars::to_text(x)))),
            v => out.push((k.clone(), crate::vars::to_text(v))),
        }
    }
    Ok((out, notes))
}

// ------------------------------------------------------------------ session

#[derive(Debug, Clone)]
pub struct Page {
    pub status: u16,
    pub url: Url,
    pub content_type: String,
    pub body: Vec<u8>,
}

impl Page {
    pub fn is_html(&self) -> bool {
        let t = self.content_type.to_ascii_lowercase();
        t.contains("text/html") || t.contains("xhtml")
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// An address for logs and messages: without the query, which can hold personal data.
pub fn shown(url: &Url) -> String {
    let mut u = url.clone();
    u.set_query(None);
    u.set_fragment(None);
    let _ = u.set_username("");
    let _ = u.set_password(None);
    u.to_string()
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// A password only travels encrypted (or inside this PC).
fn check_password_address(url: &Url) -> Result<()> {
    if url.scheme() == "https" || is_loopback(url) {
        return Ok(());
    }
    bail!("the password was not sent: {} is not an https address", shown(url))
}

struct Request {
    method: String,
    url: Url,
    headers: Vec<(String, String)>,
    /// A form body (application/x-www-form-urlencoded).
    body: Option<String>,
    has_password: bool,
}

/// Cookies and the last page. It lives as long as the flow runs and is never saved.
#[derive(Default)]
pub struct Session {
    jar: CookieStore,
    /// Address and HTML of the last page (downloads don't replace it, as in a browser).
    page: Option<(Url, String)>,
}

impl Session {
    fn resolve(&self, address: &str) -> Result<Url> {
        let address = address.trim();
        let url = match &self.page {
            Some((page, _)) => page.join(address),
            None => Url::parse(address),
        }
        .map_err(|e| anyhow!("`{address}` is not a web address: {e} (a relative address needs an earlier page in the session)"))?;
        if !matches!(url.scheme(), "http" | "https") {
            bail!("only http and https addresses work here, not {}:", url.scheme());
        }
        Ok(url)
    }

    /// Opens an address, which may be relative to the last page.
    pub fn get(&mut self, address: &str, headers: Vec<(String, String)>, timeout: Duration) -> Result<Page> {
        let url = self.resolve(address)?;
        self.send(Request { method: "GET".into(), url, headers, body: None, has_password: false }, timeout)
    }

    /// Fills in and submits a form of the last page. Returns the answer and remarks for the log.
    pub fn submit(&mut self, form: &str, fill: &Fill, mut headers: Vec<(String, String)>, timeout: Duration) -> Result<(Page, Vec<String>)> {
        let Some((page_url, html)) = &self.page else {
            bail!("open the page with the form first (http_session_get with the same session name)");
        };
        let (forms, base) = parse_forms(html);
        let form = pick_form(&forms, form, fill)?;
        if form.enctype.contains("multipart") && form.fields.iter().any(|f| f.kind == "file") {
            bail!("this form uploads files, which http_session_submit can't do: use the browser_* actions");
        }
        let from = base.and_then(|b| page_url.join(b.trim()).ok()).unwrap_or_else(|| page_url.clone());
        // An empty action means the page's own address, whatever <base> says.
        let mut url =
            if form.action.is_empty() { page_url.clone() } else { from.join(&form.action).with_context(|| format!("the form's address `{}`", form.action))? };
        if !matches!(url.scheme(), "http" | "https") {
            bail!("the form is sent by a script ({}:): use the browser_* actions", url.scheme());
        }
        url.set_fragment(None);
        if fill.password.is_some() {
            check_password_address(&url)?;
            if url.origin() != page_url.origin() {
                bail!("the password was not sent: the form goes to another site, {}", shown(&url));
            }
            if form.method != "POST" {
                bail!("the password was not sent: the form would put it in the address (method GET)");
            }
        }
        let (data, notes) = form_data(form, fill)?;
        let encoded = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(&data).finish();
        let has = |h: &[(String, String)], n: &str| h.iter().any(|(k, _)| k.eq_ignore_ascii_case(n));
        // Many sites check where a form was sent from.
        if url.origin() == page_url.origin() {
            if !has(&headers, "referer") {
                let mut r = page_url.clone();
                r.set_fragment(None);
                headers.push(("Referer".into(), r.to_string()));
            }
            if form.method == "POST" && !has(&headers, "origin") {
                headers.push(("Origin".into(), page_url.origin().ascii_serialization()));
            }
        }
        let body = if form.method == "POST" {
            Some(encoded)
        } else {
            url.set_query(Some(&encoded));
            None
        };
        let r = Request { method: form.method.clone(), url, headers, body, has_password: fill.password.is_some() };
        Ok((self.send(r, timeout)?, notes))
    }

    /// Sends a request and follows redirects, keeping the cookies of every answer.
    fn send(&mut self, mut r: Request, timeout: Duration) -> Result<Page> {
        let end = Instant::now() + timeout;
        for _ in 0..=MAX_REDIRECTS {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                bail!("{} {}: timed out", r.method, shown(&r.url));
            }
            let agent: ureq::Agent =
                ureq::Agent::config_builder().timeout_global(Some(left)).http_status_as_error(false).max_redirects(0).user_agent("AutoFlowMate").build().into();
            let mut b = ureq::http::Request::builder().method(r.method.as_str()).uri(r.url.as_str());
            for (k, v) in &r.headers {
                b = b.header(k.as_str(), v.as_str());
            }
            let cookies: Vec<String> = self.jar.get_request_values(&r.url).map(|(k, v)| format!("{k}={v}")).collect();
            if !cookies.is_empty() && !r.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("cookie")) {
                b = b.header("Cookie", cookies.join("; "));
            }
            let sent = match &r.body {
                Some(form) => agent.run(b.header("Content-Type", "application/x-www-form-urlencoded").body(form.as_bytes()).context("invalid request")?),
                None => agent.run(b.body(()).context("invalid request")?),
            };
            let mut resp = sent.map_err(|e| anyhow!("{} {}: {e}", r.method, shown(&r.url)))?;
            let set = resp.headers().get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()).filter_map(|v| RawCookie::parse(v.to_string()).ok());
            self.jar.store_response_cookies(set, &r.url);
            let header = |n: &str| resp.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            let (status, content_type, location) = (resp.status().as_u16(), header("content-type"), header("location"));

            if !matches!(status, 301 | 302 | 303 | 307 | 308) || location.is_empty() {
                let body = resp.body_mut().with_config().limit(MAX_BODY).read_to_vec().with_context(|| format!("read {}", shown(&r.url)))?;
                return Ok(Page { status, url: r.url, content_type, body });
            }
            let next = r.url.join(location.trim()).context("the site redirected to an address that is not valid")?;
            if !matches!(next.scheme(), "http" | "https") {
                bail!("the site redirected to a {}: address", next.scheme());
            }
            // 307 and 308 repeat the form; the others continue with a plain GET.
            if !matches!(status, 307 | 308) {
                r.method = "GET".into();
                r.body = None;
                r.headers.retain(|(k, _)| !k.eq_ignore_ascii_case("origin"));
            } else if r.has_password && next.origin() != r.url.origin() {
                bail!("stopped: the site asked to send the password on to {}", shown(&next));
            }
            if next.origin() != r.url.origin() {
                r.headers.retain(|(k, _)| !["cookie", "authorization", "referer"].contains(&k.to_ascii_lowercase().as_str()));
            }
            r.url = next;
        }
        bail!("the site redirected more than {MAX_REDIRECTS} times")
    }

    /// Makes an answer the page that the next submit starts from.
    pub fn remember(&mut self, page: &Page) {
        if page.is_html() {
            self.page = Some((page.url.clone(), page.text()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill<'a>(fields: &'a [(String, Value)], button: &'a str) -> Fill<'a> {
        Fill { fields, password: None, button }
    }

    fn pairs(d: &[(String, String)]) -> Vec<(&str, &str)> {
        d.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect()
    }

    const PAGE: &str = r#"<html><head><base href="/app/"><script>var x = '<form id="fake">';</script></head><body>
      <!-- <form id="commented"> -->
      <form id=search><input name=q value="a &amp; b"></form>
      <form id="main" method="post" action="go.aspx?x=1&amp;y=2">
        <input type="hidden" name="__VIEWSTATE" value="/wEP+a=" /><input name="ctl00$user" id="user">
        <input type=password name="ctl00$pw" id=pw value=old><input type=checkbox name=keep checked><input type=checkbox name=news value=yes>
        <input type=radio name=size value=s checked><input type=radio name=size value=m><input name=off value=1 disabled>
        <select name="ctl00$batch" id="batch"><option value="0">--<option value="48" selected>Adv &amp; IT <option>Plain  text</select>
        <textarea name=note>
line <b>1</b></textarea>
        <input type=submit name=go value="Go"><input type=submit name=export value="Export"><input type=button name=js value=js>
      </form><input name=late form=main value=z></body></html>"#;

    #[test]
    fn reads_forms_like_a_browser() {
        let (forms, base) = parse_forms(PAGE);
        assert_eq!(base.as_deref(), Some("/app/"));
        assert_eq!(forms.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["search", "main"]);
        assert_eq!(forms[0].fields[0].value, "a & b");
        let f = &forms[1];
        assert_eq!((f.method.as_str(), f.action.as_str()), ("POST", "go.aspx?x=1&y=2"));
        let (d, notes) = form_data(f, &fill(&[], "export")).unwrap();
        assert!(notes.is_empty());
        assert_eq!(
            pairs(&d),
            [
                ("__VIEWSTATE", "/wEP+a="),
                ("ctl00$user", ""),
                ("ctl00$pw", "old"),
                ("keep", "on"),
                ("size", "s"),
                ("ctl00$batch", "48"),
                ("note", "line <b>1</b>"),
                ("export", "Export"),
                ("late", "z")
            ]
        );
        let v = f.describe();
        assert_eq!(v["options"]["batch"][2], json!({"value": "Plain text", "text": "Plain text"}));
        assert_eq!(v["options"]["ctl00$batch"][1]["text"], "Adv & IT");
        assert!(!v.to_string().contains("old"), "password box left out");
    }

    #[test]
    fn fills_by_name_id_text_and_tick() {
        let (forms, _) = parse_forms(PAGE);
        let given = [
            ("user".to_string(), json!("me")),
            ("batch".into(), json!("plain text")),
            ("keep".into(), json!(false)),
            ("news".into(), json!(true)),
            ("size".into(), json!("m")),
            ("__EVENTTARGET".into(), json!("x")),
            ("typo".into(), json!(1)),
        ];
        let fl = Fill { fields: &given, password: Some(("pw", "s&cret")), button: "" };
        let f = pick_form(&forms, "", &fl).unwrap();
        assert_eq!(f.id, "main");
        let (d, notes) = form_data(f, &fl).unwrap();
        let get = |k: &str| d.iter().filter(|(n, _)| n == k).map(|(_, v)| v.as_str()).collect::<Vec<_>>();
        assert_eq!(get("ctl00$user"), ["me"]);
        assert_eq!(get("ctl00$pw"), ["s&cret"]);
        assert_eq!(get("ctl00$batch"), ["Plain text"]);
        assert!(get("keep").is_empty());
        assert_eq!((get("news"), get("size")), (vec!["yes"], vec!["m"]));
        assert_eq!(get("__EVENTTARGET"), ["x"]);
        assert!(get("go").is_empty() && get("export").is_empty());
        assert_eq!(notes.len(), 1, "{notes:?}");
    }

    #[test]
    fn says_what_is_wrong() {
        let (forms, _) = parse_forms(PAGE);
        let e = |f: &Fill| form_data(&forms[1], f).unwrap_err().to_string();
        assert!(e(&fill(&[], "js")).contains("__EVENTTARGET"));
        assert!(e(&fill(&[], "nope")).contains("no button"));
        assert!(e(&fill(&[("go".into(), json!(1))], "")).contains("is a button"));
        assert!(e(&Fill { password: Some(("nope", "hunter2")), ..Default::default() }).contains("nothing was sent"));
        assert!(pick_form(&forms, "zzz", &Fill::default()).unwrap_err().to_string().contains("search, main"));
        assert!(pick_form(&[], "", &Fill::default()).unwrap_err().to_string().contains("JavaScript"));
        assert_eq!(pick_form(&forms, "2", &Fill::default()).unwrap().id, "main");
    }

    #[test]
    fn passwords_need_https_or_this_pc() {
        let ok = |u: &str| check_password_address(&Url::parse(u).unwrap()).is_ok();
        assert!(ok("https://example.com/") && ok("http://127.0.0.1:8080/") && ok("http://localhost/") && ok("http://[::1]/"));
        assert!(!ok("http://example.com/") && !ok("http://localhost.example.com/"));
        assert_eq!(shown(&Url::parse("https://u:p@example.com/a?pan=1#x").unwrap()), "https://example.com/a");
    }
}
