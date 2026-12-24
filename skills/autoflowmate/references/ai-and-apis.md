# AI models and web APIs

`ai_prompt` sends one prompt and stores the reply. Providers:

| `provider` | Needs | Notes |
|---|---|---|
| `lmstudio` (default) | LM Studio's local server running with a model loaded (Developer tab → Start Server, port 1234) | Data stays on the PC; `model` empty = the loaded model |
| `ollama` | Ollama running (port 11434) and `model` | local |
| `openai_compatible` | `base_url` (e.g. `http://localhost:8000/v1`) | vLLM, LocalAI, Groq, OpenRouter… |
| `openai` | `api_key_secret` | default model `gpt-4.1-mini` |
| `gemini` | `api_key_secret` | default model `gemini-2.5-flash` |
| `anthropic` | `api_key_secret` | Claude; default model `claude-opus-5-5` |

These are **provider presets**. The user can change them or add more (Groq, OpenRouter, a company
server) in Studio under **File > Settings > AI providers**; they are saved in
`%APPDATA%\AutoFlowMate\presets.json`. A step's empty `model`, `base_url` and `api_key_secret`
take the preset's default model, server and key name (`openai` → secret `openai`, and so on), so
a minimal step is just `provider` + `prompt`. A flow that names a self-made preset needs the same
preset on the PC that runs it; for flows you hand to other people prefer the built-in names or
spell out `base_url` and `model`. In Studio, the ⟳ next to Model lists the models LM Studio or
Ollama currently has.

- `system` = instructions, `prompt` = the text with `${variables}`.
- **`labels`** (e.g. `["Fav", "UnFav", "Neutral"]`) tells the model to answer with one label and
  guarantees the stored value is exactly one of them; an answer matching none fails the step
  (add `retries`, and `on_error: continue` for batches).
- `json: true` asks for JSON and stores the parsed object (`${reply.sentiment}`).
- `temperature` (0 = predictable; not sent to Claude), `max_tokens` (default 4096; thinking models
  need room), `timeout_ms`.
- API keys: the user runs `autoflow secret set openai` once (or 🔑 Set key… in Studio) and the flow
  says `"api_key_secret": "openai"`. Never put a key in the flow.
- **Privacy:** cloud providers receive the text. Before sending customer or financial data to
  OpenAI/Gemini/Claude, confirm with the user; suggest `lmstudio` to keep data on the PC.
- For a batch, check once that a local server is up (see `classify_comments.json`: an
  `http_request` to `http://localhost:1234/v1/models` with `status_var`, then `stop` with a clear
  message) instead of failing every row.

## Web APIs (http_request)

`http_request`: `method`, `url`, `headers` (object), `body` (a string is sent as-is; an object is
sent as JSON), `bearer_secret` (token from Credential Manager → `Authorization: Bearer …`),
`save_to` (download a file), `output_var` (JSON responses become objects: `${response.items.0.name}`),
`status_var`, `fail_on_error_status` (default true), `timeout_ms`. In a dry run only GET/HEAD
requests that don't save a file are made.

## Web sites with a login, no browser (http_session_*)

Faster than `browser_*` and nothing appears on screen, but **no JavaScript runs**. It fits plain
server pages (ASP.NET, PHP). Use `browser_*` for CAPTCHAs, pages built by scripts, and logins that
encrypt the password in the page. `http_request` is separate: it keeps no cookies.

```json
{ "id": "open",   "action": "http_session_get", "session": "portal", "url": "https://portal.example.com/login.aspx" },
{ "id": "login",  "action": "http_session_submit", "session": "portal", "fields": { "txt_username": "${user}" },
  "password_field": "txt_password", "password_secret": "myportal", "button": "log_btn", "expect_text": "Logout" },
{ "id": "report", "action": "http_session_get", "session": "portal", "url": "Report.aspx", "form_var": "form" },
{ "id": "export", "action": "http_session_submit", "session": "portal", "fields": { "ddlBatch": "Batch 7" },
  "button": "btnExport", "save_to": "report.xls" }
```

- Steps with the same `session` share cookies and the current page (sub-flows too) until the flow
  ends. `http_session_submit` uses the form on the session's last page, so open that page first.
  A saved file does not replace the current page.
- `fields`: by `name` or `id`. Dropdowns take the value or the visible text, checkboxes true/false,
  `null` leaves a field out. Hidden and unlisted fields keep the page's values: never copy
  `__VIEWSTATE` into the flow.
- A dropdown that reloads the page (ASP.NET `__doPostBack`) needs its own submit with
  `"__EVENTTARGET": "<the dropdown's name>"` in `fields`, before the next step.
- `form_var` gives `${form.options.ddlBatch}`, a list of `{value, text}`, for example to pick the
  newest batch.
- Password: never in `fields`. The user stores it with `autoflow secret set NAME`; it is only sent
  over https, to the site the page came from.
- Always set `expect_text` on the login (text only shown when logged in): many sites answer a wrong
  password with status 200.
- `save_to` fails when a web page comes in place of the file. File uploads are not supported.
- A dry run sends nothing and leaves the variables empty.
