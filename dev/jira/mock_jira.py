#!/usr/bin/env python3
"""Minimal local Jira Digital Twin (REST v3/v2 + interactive /browse/<KEY> UI)."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse
import argparse
import html
import json
import re
import threading

STATUS_CATEGORIES = {
    "To Do": ("new", "#4b5563", "#e5e7eb"),
    "In Progress": ("indeterminate", "#1d4ed8", "#dbeafe"),
    "In Review": ("indeterminate", "#0369a1", "#e0f2fe"),
    "Done": ("done", "#15803d", "#dcfce7"),
    "Closed": ("done", "#15803d", "#dcfce7"),
}

LOCK = threading.Lock()
ISSUES = {
    "PAY-1423": {
        "key": "PAY-1423",
        "summary": "Demo worktree feature: Jira + GitLab live status",
        "status": "In Progress",
    },
    "PAY-1424": {
        "key": "PAY-1424",
        "summary": "Polish sidebar Variant B status pills",
        "status": "In Review",
    },
    "PAY-1425": {
        "key": "PAY-1425",
        "summary": "Shipped detached worktree cleanup sheet",
        "status": "Done",
    },
    "PAY-1426": {
        "key": "PAY-1426",
        "summary": "Investigate follow-up improvements",
        "status": "To Do",
    },
}


def ensure_issue(key: str) -> dict:
    k = key.strip().upper()
    with LOCK:
        if k not in ISSUES:
            ISSUES[k] = {
                "key": k,
                "summary": f"Digital twin ticket {k}",
                "status": "To Do",
            }
        return dict(ISSUES[k])


def to_jira_json(issue: dict) -> dict:
    status = issue["status"]
    cat_key = STATUS_CATEGORIES.get(status, ("indeterminate",))[0]
    return {
        "key": issue["key"],
        "fields": {
            "summary": issue["summary"],
            "status": {
                "name": status,
                "statusCategory": {"key": cat_key, "name": cat_key.title()},
            },
        },
    }


def extract_keys_from_jql(jql: str) -> list[str]:
    m = re.search(r"key\s+in\s*\(([^)]+)\)", jql, re.IGNORECASE)
    if m:
        return [part.strip().strip("'\"").upper() for part in m.group(1).split(",") if part.strip()]
    m2 = re.search(r"key\s*=\s*['\"]?([A-Za-z][A-Za-z0-9_]+-\d+)['\"]?", jql, re.IGNORECASE)
    if m2:
        return [m2.group(1).upper()]
    with LOCK:
        return list(ISSUES.keys())


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        pass

    def send_json(self, code: int, payload: object):
        body = json.dumps(payload).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def send_html(self, code: int, body_str: str):
        body = body_str.encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        parsed = urlparse(self.path)
        path = parsed.path

        if path == "/health":
            return self.send_json(200, {"ok": True})

        if path in ("/rest/api/3/search/jql", "/rest/api/2/search", "/rest/api/3/search"):
            qs = parse_qs(parsed.query)
            jql = qs.get("jql", [""])[0]
            keys = extract_keys_from_jql(jql)
            issues = [to_jira_json(ensure_issue(k)) for k in keys]
            return self.send_json(200, {"issues": issues, "total": len(issues)})

        m = re.match(r"^/rest/api/[23]/issue/([^/]+)$", path)
        if m:
            return self.send_json(200, to_jira_json(ensure_issue(m.group(1))))

        m = re.match(r"^/browse/([^/]+)$", path)
        if m:
            issue = ensure_issue(m.group(1))
            key = html.escape(issue["key"])
            summary = html.escape(issue["summary"])
            status = html.escape(issue["status"])
            _, fg, bg = STATUS_CATEGORIES.get(issue["status"], ("unknown", "#e5e7eb", "#374151"))
            buttons = "\n".join(
                f'<button onclick="setStatus(\'{html.escape(s)}\')" '
                f'class="btn {"active" if s == issue["status"] else ""}">{html.escape(s)}</button>'
                for s in STATUS_CATEGORIES
            )
            page = f"""<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>{key} - Jira Digital Twin</title>
<style>
  body {{ font-family: -apple-system, BlinkMacSystemFont, sans-serif; background: #16181d; color: #e6e8ec; margin: 0; padding: 32px; }}
  .card {{ max-width: 680px; margin: 0 auto; background: #1f2229; border: 1px solid #313540; border-radius: 12px; padding: 24px; }}
  .top {{ display: flex; justify-content: space-between; align-items: center; margin-bottom: 12px; }}
  .key {{ font-family: ui-monospace, monospace; color: #60a5fa; font-weight: 600; font-size: 14px; }}
  .badge {{ padding: 4px 10px; border-radius: 6px; font-size: 12px; font-weight: 600; background: {bg}; color: {fg}; }}
  h1 {{ margin: 0 0 18px 0; font-size: 20px; line-height: 1.35; }}
  .label {{ font-size: 12px; color: #9ca3af; margin-bottom: 8px; }}
  .row {{ display: flex; gap: 8px; flex-wrap: wrap; }}
  .btn {{ background: #2b303a; color: #e6e8ec; border: 1px solid #3b4252; border-radius: 6px; padding: 8px 12px; cursor: pointer; font-size: 13px; }}
  .btn:hover {{ background: #363c48; }}
  .btn.active {{ border-color: #60a5fa; background: #1e3a5f; }}
  .hint {{ margin-top: 16px; font-size: 12px; color: #9ca3af; }}
</style>
</head>
<body>
  <div class="card">
    <div class="top">
      <span class="key">{key}</span>
      <span id="badge" class="badge">{status}</span>
    </div>
    <h1>{summary}</h1>
    <div class="label">Change workflow status (AbroMux sidebar picks it up on next poll):</div>
    <div class="row">{buttons}</div>
    <div class="hint" id="msg">Local Jira Digital Twin &middot; http://localhost:{SERVER_PORT}</div>
  </div>
  <script>
    async function setStatus(status) {{
      const res = await fetch('/api/status/{key}', {{
        method: 'POST',
        headers: {{ 'Content-Type': 'application/json' }},
        body: JSON.stringify({{ status }})
      }});
      if (res.ok) location.reload();
    }}
  </script>
</body>
</html>"""
            return self.send_html(200, page)

        self.send_json(404, {"error": f"Not found: {path}"})

    def do_POST(self):
        parsed = urlparse(self.path)
        m = re.match(r"^/api/status/([^/]+)$", parsed.path)
        if not m:
            return self.send_json(404, {"error": "Not found"})
        length = int(self.headers.get("Content-Length", "0") or 0)
        raw = self.rfile.read(length) if length > 0 else b"{}"
        try:
            body = json.loads(raw.decode("utf-8"))
        except Exception:
            return self.send_json(400, {"error": "Invalid JSON"})
        status = str(body.get("status", "")).strip()
        if not status:
            return self.send_json(400, {"error": "Missing status"})
        key = m.group(1).strip().upper()
        ensure_issue(key)
        with LOCK:
            ISSUES[key]["status"] = status
            if "summary" in body and str(body["summary"]).strip():
                ISSUES[key]["summary"] = str(body["summary"]).strip()
            updated = dict(ISSUES[key])
        self.send_json(200, to_jira_json(updated))


SERVER_PORT = 8931


def main():
    global SERVER_PORT
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=8931)
    args = parser.parse_args()
    SERVER_PORT = args.port
    srv = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    print(f"Jira digital twin listening on http://127.0.0.1:{args.port}", flush=True)
    srv.serve_forever()


if __name__ == "__main__":
    main()
