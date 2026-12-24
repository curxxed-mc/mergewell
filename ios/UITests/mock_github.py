#!/usr/bin/env python3
"""A stand-in for GitHub's API, for the iOS UI tests.

    mock_github.py serve LOG    answer on 127.0.0.1:8099, noting writes in LOG
    mock_github.py check LOG    fail unless the UI tests' writes arrived

It also serves a small Git repository to clone and push to, kept in LOG.git.
GET /test/teammate makes a commit there, as if somebody else pushed.

Everything in it is made up. State lives in memory, so a merged pull request
leaves the list like it would on GitHub.
"""

import base64
import hashlib
import json
import os
import shutil
import subprocess
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse

TOKEN = "Bearer ui-test-token"
GIT_LOGIN = "Basic " + base64.b64encode(b"ines:ui-test-token").decode()
HEAD = "c0ffee0123456789c0ffee0123456789c0ffee01"
REPO = "/repos/sample/orchard"
SYNC = "/repos/ines/mergewell-sync"

MAIN_RS = """use orchard::{Basket, Tree};

/// Picks every ripe apple, tallest tree first.
fn main() {
    let mut trees = Tree::load_all("orchard.toml");
    trees.sort_by_key(|t| std::cmp::Reverse(t.height));

    let mut basket = Basket::with_capacity(40);
    for tree in &trees {
        for apple in tree.apples().filter(|a| a.is_ripe()) {
            if basket.is_full() {
                println!("Basket full after {} apples", basket.len());
                return;
            }
            basket.add(apple);
        }
    }
    println!("Picked {} apples", basket.len());
}
"""

PATCH = """@@ -5,9 +5,12 @@ fn main() {
     let mut trees = Tree::load_all("orchard.toml");
     trees.sort_by_key(|t| std::cmp::Reverse(t.height));
 
-    let mut basket = Basket::new();
+    let mut basket = Basket::with_capacity(40);
     for tree in &trees {
-        for apple in tree.apples() {
+        for apple in tree.apples().filter(|a| a.is_ripe()) {
+            if basket.is_full() {
+                return;
+            }
             basket.add(apple);
         }
     }"""

FILES = [
    {"filename": "src/main.rs", "status": "modified", "additions": 5,
     "deletions": 2, "changes": 7, "patch": PATCH},
    {"filename": "docs/apple.png", "status": "added", "additions": 0,
     "deletions": 0, "changes": 0},
    {"filename": "docs/picking.md", "previous_filename": "docs/apples.md",
     "status": "renamed", "additions": 1, "deletions": 1, "changes": 2,
     "patch": "@@ -1,2 +1,2 @@\n # Picking\n-Pick everything.\n+Pick only what's ripe.\n\\ No newline at end of file"},
]

REPO_JSON = {
    "full_name": "sample/orchard", "description": "Keeps track of apple trees",
    "default_branch": "main", "stargazers_count": 128, "private": True,
    "html_url": "https://github.com/sample/orchard",
    "clone_url": "https://github.com/sample/orchard.git",
    "pushed_at": "2026-12-20T10:00:00Z", "updated_at": "2026-12-20T10:00:00Z",
}


def git(repo, *args, **more):
    env = {**os.environ, "GIT_AUTHOR_NAME": "Tomas", "GIT_AUTHOR_EMAIL": "tomas@example.com",
           "GIT_COMMITTER_NAME": "Tomas", "GIT_COMMITTER_EMAIL": "tomas@example.com"}
    return subprocess.run(["git", "-C", repo, *args], env=env, check=True,
                          capture_output=True, text=True, **more).stdout.strip()


def commit_file(repo, path, text, message):
    """Adds a file at the top of the bare repository's main branch."""
    blob = git(repo, "hash-object", "-w", "--stdin", input=text)
    try:
        parent = git(repo, "rev-parse", "--verify", "-q", "refs/heads/main")
    except subprocess.CalledProcessError:
        parent = None
    tree = [l for l in (git(repo, "ls-tree", parent).splitlines() if parent else [])
            if l.split("\t")[1] != path]
    tree = git(repo, "mktree", input="\n".join(tree + [f"100644 blob {blob}\t{path}"]) + "\n")
    new = git(repo, "commit-tree", tree, "-m", message, *(["-p", parent] if parent else []))
    git(repo, "update-ref", "refs/heads/main", new)


def make_repo(repo):
    shutil.rmtree(repo, ignore_errors=True)
    subprocess.run(["git", "init", "-q", "--bare", "-b", "main", repo], check=True)
    commit_file(repo, "README.md", "# Orchard\n", "First tree")
    commit_file(repo, "main.rs", MAIN_RS, "Read the orchard from a file")


def user(login):
    return {"login": login}


def pull(number, title, author, branch, draft=False, body="", sha=HEAD):
    ref = {"repo": {"full_name": "sample/orchard"}}
    return {
        "number": number, "node_id": f"PR_{number}", "title": title,
        "body": body, "user": user(author), "draft": draft,
        "head": {"ref": branch, "sha": sha, **ref},
        "base": {"ref": "main", "sha": "0" * 40, **ref},
        "updated_at": "2026-12-20T10:00:00Z",
        "html_url": f"https://github.com/sample/orchard/pull/{number}",
    }


def sha(text):
    return hashlib.sha1(text.encode()).hexdigest()


class State:
    # The synced logins: None without a repository, empty without a file.
    sync = None
    pulls = [
        pull(12, "Only pick ripe apples", "ines", "ripe-only",
             body="The basket kept filling up with **unripe** apples.\n\n- Skips them\n- Stops when it's full"),
        pull(11, "Try a bigger ladder", "tomas", "ladder", draft=True, sha="1" * 40),
    ]
    comments = [{"user": user("tomas"), "created_at": "2026-12-19T09:00:00Z",
                 "body": "Tried it on the north field, works well."}]
    reviews = []
    inline = [{"id": 501, "in_reply_to_id": None, "user": user("tomas"),
               "created_at": "2026-12-19T09:30:00Z", "path": "src/main.rs",
               "line": 11, "side": "RIGHT",
               "body": "Should this say how many it picked?"}]
    writes = []


COMMITS = [
    ("a1" * 20, "Sort trees by height\n\nThe tall ones get the most sun.\n\nCo-authored-by: Tomas <tomas@example.com>", "ines"),
    ("b2" * 20, "Read the orchard from a file", "tomas"),
    ("c3" * 20, "First tree", "ines"),
]


def commit(sha, message, author):
    return {"sha": sha, "author": user(author), "parents": [{"sha": "d4" * 20}],
            "commit": {"message": message, "author": {
                "name": author, "email": f"{author}@example.com",
                "date": "2026-12-18T08:00:00Z"}}}


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    log_path = None

    def log_message(self, *args):
        pass

    def reply(self, value, status=200):
        body = value.encode() if isinstance(value, str) else json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def git_backend(self, body=b""):
        """Hands a clone, fetch or push to the real Git."""
        if self.headers.get("Authorization") != GIT_LOGIN:
            return self.reply({}, 401)
        url = urlparse(self.path)
        repo = os.path.abspath(self.log_path + ".git")
        inside = url.path.removeprefix("/git/sample/orchard.git")
        out = subprocess.run(["git", "http-backend"], input=body, capture_output=True, env={
            **os.environ, "GIT_PROJECT_ROOT": repo, "GIT_HTTP_EXPORT_ALL": "1",
            "REMOTE_USER": "ines", "PATH_INFO": inside, "QUERY_STRING": url.query,
            "REQUEST_METHOD": self.command, "CONTENT_LENGTH": str(len(body)),
            "CONTENT_TYPE": self.headers.get("Content-Type", "")}).stdout
        head, _, body = out.partition(b"\r\n\r\n")
        self.send_response(200)
        for line in head.decode().splitlines():
            self.send_header(*line.split(": ", 1))
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def signed_in(self):
        if self.headers.get("Authorization") == TOKEN:
            return True
        self.reply({"message": "Bad credentials"}, 401)
        return False

    def do_GET(self):
        path = urlparse(self.path).path
        if path == "/":
            return self.reply({})
        if path.startswith("/git/sample/orchard.git/"):
            return self.git_backend()
        if path == "/test/teammate":
            commit_file(self.log_path + ".git", "LADDERS.md", "Two so far.\n", "Count the ladders")
            return self.reply({})
        if not self.signed_in():
            return
        s = State
        lists = {
            "/user": {**user("ines"), "id": 7, "name": "Ines"},
            "/user/repos": [REPO_JSON, {**REPO_JSON, "full_name": "sample/cider",
                                        "description": "Pressing and bottling", "private": False,
                                        "html_url": "https://github.com/sample/cider"}],
            REPO: REPO_JSON,
            f"{REPO}/branches": [{"name": n} for n in ("main", "ripe-only", "ladder")],
            f"{REPO}/commits": [commit(*c) for c in COMMITS],
            f"{REPO}/pulls": s.pulls,
            f"{REPO}/pulls/12/files": FILES,
            f"{REPO}/pulls/11/files": FILES[2:],
            f"{REPO}/issues/12/comments": s.comments,
            f"{REPO}/pulls/12/reviews": s.reviews,
            f"{REPO}/pulls/12/comments": s.inline,
            f"/raw/sample/orchard/main/src/main.rs": MAIN_RS,
            f"/raw/sample/orchard/main/README.md": "# Orchard\n\nKeeps track of apple trees.\n",
        }
        if path in lists:
            return self.reply(lists[path])
        if path == SYNC and s.sync is not None:
            return self.reply({"private": True})
        if path == f"{SYNC}/contents/accounts.sealed" and s.sync:
            return self.reply({"content": s.sync, "sha": sha(s.sync)})
        if path.startswith(f"{REPO}/git/trees/"):
            blob = lambda p, n: {"path": p, "type": "blob", "size": n}
            tree = lambda p: {"path": p, "type": "tree"}
            return self.reply({"truncated": False, "tree": [
                tree("docs"), blob("docs/apple.png", 20480), blob("docs/apples.md", 32),
                tree("src"), blob("src/main.rs", len(MAIN_RS)), blob("README.md", 40),
                blob("orchard.toml", 220)]})
        if path.endswith("/check-runs"):
            runs = [("build", "success"), ("test", "success"), ("lint", "skipped")]
            return self.reply({"check_runs": [
                {"name": n, "status": "completed", "conclusion": c,
                 "html_url": "https://github.com/sample/orchard/actions"} for n, c in runs]})
        if path.endswith("/status"):
            return self.reply({"statuses": []})
        for c in COMMITS:
            if path == f"{REPO}/commits/{c[0]}":
                return self.reply({**commit(*c), "files": FILES})
        if path.startswith(f"{REPO}/issues/") or path.startswith(f"{REPO}/pulls/"):
            return self.reply([])
        self.reply({"message": "Not Found"}, 404)

    def write(self):
        length = int(self.headers.get("Content-Length") or 0)
        if self.headers.get("Transfer-Encoding") == "chunked":
            raw = b""
            while size := int(self.rfile.readline().strip(), 16):
                raw += self.rfile.read(size)
                self.rfile.readline()
            self.rfile.readline()
        else:
            raw = self.rfile.read(length)
        if self.path.startswith("/git/sample/orchard.git/"):
            return self.git_backend(raw)
        body = json.loads(raw) if raw else None
        if not self.signed_in():
            return
        path = urlparse(self.path).path
        s = State
        s.writes.append({"what": f"{self.command} {path}", "body": body})
        with open(self.log_path, "w") as f:
            json.dump(s.writes, f, indent=2)
        now = "2026-12-21T12:00:00Z"
        if path == "/user/repos" and body["name"] == "mergewell-sync" and body["private"]:
            s.sync = ""
            return self.reply({"private": True}, 201)
        if path == f"{SYNC}/contents/accounts.sealed" and s.sync is not None:
            if body.get("sha") != (sha(s.sync) if s.sync else None):
                return self.reply({"message": "does not match"}, 409)
            s.sync = body["content"]
            return self.reply({}, 201)
        if path == f"{REPO}/issues/12/comments":
            s.comments.append({"user": user("ines"), "created_at": now, "body": body["body"]})
        elif path == f"{REPO}/pulls/12/reviews":
            state = {"APPROVE": "APPROVED"}.get(body["event"], "CHANGES_REQUESTED")
            s.reviews.append({"user": user("ines"), "submitted_at": now,
                              "state": state, "body": body["body"]})
        elif path == f"{REPO}/pulls/12/comments":
            s.inline.append({"id": 502, "in_reply_to_id": None, "user": user("ines"),
                             "created_at": now, "path": body["path"], "line": body["line"],
                             "side": body["side"], "body": body["body"]})
        elif path == f"{REPO}/pulls/12/comments/501/replies":
            s.inline.append({"id": 503, "in_reply_to_id": 501, "user": user("ines"),
                             "created_at": now, "path": "src/main.rs", "line": 11,
                             "side": "RIGHT", "body": body["body"]})
        elif path == f"{REPO}/pulls/12/merge":
            s.pulls = [p for p in s.pulls if p["number"] != 12]
        elif not path.startswith(f"{REPO}/git/refs/"):
            return self.reply({"message": "Not Found"}, 404)
        self.reply({})

    do_POST = do_PUT = do_PATCH = do_DELETE = write


def check(path):
    with open(path) as f:
        writes = json.load(f)
    print(json.dumps(writes, indent=2))
    # Retried tests can leave repeats, so look for each one, in order.
    expected = [
        ("POST", f"{REPO}/pulls/12/comments",
         {"path": "src/main.rs", "side": "RIGHT", "commit_id": HEAD, "body": "Nice and clear"}),
        ("POST", f"{REPO}/pulls/12/comments/501/replies", {"body": "Good idea"}),
        ("POST", f"{REPO}/pulls/12/reviews", {"event": "APPROVE", "commit_id": HEAD}),
        ("PUT", f"{REPO}/pulls/12/merge", {"merge_method": "squash"}),
        ("DELETE", f"{REPO}/git/refs/heads/ripe-only", {}),
    ]
    rest = iter(writes)
    for method, where, fields in expected:
        for w in rest:
            if w["what"] == f"{method} {where}" and all(
                    (w["body"] or {}).get(k) == v for k, v in fields.items()):
                break
        else:
            sys.exit(f"missing: {method} {where} {fields}")
    print("Every write arrived.")
    log = git(path + ".git", "log", "--format=%s|%an|%ae", "refs/heads/main")
    print(log)
    if "Water twice a day|Ines|7+ines@users.noreply.github.com" not in log.splitlines():
        sys.exit("missing: the pushed commit")
    if "Count the ladders|Tomas|tomas@example.com" not in log.splitlines():
        sys.exit("missing: the teammate's commit")
    print(git(path + ".git", "show", "refs/heads/main:README.md"))
    git(path + ".git", "rev-parse", "--verify", "refs/heads/watering")


if __name__ == "__main__":
    command, log = sys.argv[1:3]
    if command == "check":
        check(log)
    else:
        Handler.log_path = log
        make_repo(log + ".git")
        ThreadingHTTPServer(("127.0.0.1", 8099), Handler).serve_forever()
