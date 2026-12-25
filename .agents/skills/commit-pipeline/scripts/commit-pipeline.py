import os
import sys
sys.dont_write_bytecode = True
import hashlib
import json
import sqlite3
import subprocess
import shutil
import urllib.parse
import urllib.request
import uuid

def resolve_ai_cli():
    cli = shutil.which("opencode.exe") or shutil.which("opencode")
    if cli and cli.lower().endswith((".cmd", ".bat")):
        exe = os.path.join(os.path.dirname(cli), "node_modules", "opencode-ai", "bin", "opencode.exe")
        if os.path.exists(exe):
            return exe
    return cli or "opencode"

# Configuration for AI Committer
AI_CLI = resolve_ai_cli()
AI_CMD = "run --auto"
AI_MODEL = "opencode/deepseek-v4.1-flash-free"
AI_VARIANT = "high"
INSTRUCTIONS_PATH = ".agents/skills/commit-pipeline/SKILL.md"

def get_config():
    config = {}
    current = None
    if not os.path.exists('.exclusion-config'):
        return config
        
    with open('.exclusion-config', 'r', encoding='utf-8') as f:
        for line in f:
            line = line.strip()
            if not line or line.startswith('#'): continue
            if line.startswith('[') and line.endswith(']'):
                current = line[1:-1]
                config[current] = []
            elif current:
                config[current].append(line)
    return config

def apply_submodule_sparse_checkout(config):
    for section, patterns in config.items():
        if section in ("netlify:/", "remote:/"):
            continue

        if os.path.exists(os.path.join(section, '.git')):
            print(f"=== Applying sparse-checkout exclusions to {section} ===")
            subprocess.run(["git", "sparse-checkout", "init", "--no-cone"], cwd=section, check=True)
            # /* = include all, !/ = exclude (inverted .gitignore semantics) - sparse-checkout requires negation
            sparse_patterns = ["/*"] + [f"!/{p.lstrip('/')}" for p in patterns]
            subprocess.run(["git", "sparse-checkout", "set", "--stdin"], cwd=section, input="\n".join(sparse_patterns).encode('utf-8'), check=True)

def parse_github_raw_url(url):
    parsed = urllib.parse.urlparse(url)
    if parsed.netloc != "raw.githubusercontent.com":
        return None
    parts = parsed.path.lstrip("/").split("/")
    if len(parts) < 4:
        return None
    owner, repo = parts[0], parts[1]
    if len(parts) >= 6 and parts[2] == "refs" and parts[3] in ("heads", "tags"):
        ref = "/".join(parts[2:5])
        rel_path = "/".join(parts[5:])
    else:
        ref = parts[2]
        rel_path = "/".join(parts[3:])
    return owner, repo, ref, urllib.parse.unquote(rel_path)

def fetch_github_tree(owner, repo, ref, cache):
    key = (owner, repo, ref)
    if key in cache:
        return cache[key]
    api_url = f"https://api.github.com/repos/{owner}/{repo}/git/trees/{urllib.parse.quote(ref, safe='/')}?recursive=1"
    headers = {"User-Agent": "commit-pipeline"}
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if token:
        headers["Authorization"] = f"Bearer {token}"
    try:
        req = urllib.request.Request(api_url, headers=headers)
        with urllib.request.urlopen(req, timeout=15) as resp:
            tree = json.loads(resp.read().decode("utf-8")).get("tree", [])
        cache[key] = {item["path"]: item["sha"] for item in tree if item.get("type") == "blob"}
    except Exception:
        cache[key] = None
    return cache[key]

def remote_checksum_matches(url, local_bytes, tree_cache):
    gh = parse_github_raw_url(url)
    if gh:
        owner, repo, ref, rel_path = gh
        tree = fetch_github_tree(owner, repo, ref, tree_cache)
        remote_sha = tree.get(rel_path) if tree else None
        if not remote_sha:
            return False
        local_sha = hashlib.sha1(f"blob {len(local_bytes)}\0".encode("utf-8") + local_bytes).hexdigest()
        return local_sha == remote_sha

    try:
        req = urllib.request.Request(url, method="HEAD", headers={"User-Agent": "commit-pipeline"})
        with urllib.request.urlopen(req, timeout=15) as resp:
            etag = (resp.headers.get("ETag") or "").strip().removeprefix("W/").strip('"').lower()
    except Exception:
        return False

    if len(etag) == 32:
        return etag == hashlib.md5(local_bytes).hexdigest()
    if len(etag) == 64:
        return etag == hashlib.sha256(local_bytes).hexdigest()
    return False

def download_remote_files(config):
    lines = []
    if "remote:/" in config:
        lines.extend(config["remote:/"])
    if os.path.exists('.filemodules'):
        with open('.filemodules', 'r', encoding='utf-8') as f:
            for line in f:
                line = line.strip()
                if line and not line.startswith('#'):
                    lines.append(line)
    if not lines:
        return
    print("=== Downloading remote files ===")
    tree_cache = {}
    for line in lines:
        if '=' not in line:
            continue
        url, dest = [x.strip() for x in line.split('=', 1)]
        try:
            local_bytes = None
            if os.path.isfile(dest):
                with open(dest, 'rb') as f:
                    local_bytes = f.read()
                if remote_checksum_matches(url, local_bytes, tree_cache):
                    print(f"Skipping {dest} (checksum matches)")
                    continue

            dest_dir = os.path.dirname(dest)
            if dest_dir:
                os.makedirs(dest_dir, exist_ok=True)
            print(f"Downloading {url} -> {dest}")
            with urllib.request.urlopen(url, timeout=30) as resp:
                remote_bytes = resp.read()
            if local_bytes is not None and hashlib.sha256(remote_bytes).digest() == hashlib.sha256(local_bytes).digest():
                print(f"Skipping write for {dest} (checksum matches)")
                continue
            with open(dest, 'wb') as f:
                f.write(remote_bytes)
        except Exception as e:
            print(f"Failed to download {url}: {e}")

def read_additional_info():
    """Prompt the user for additional commit/push info from the terminal.
    Read lines until an empty line or EOF; returns a single string."""
    print("=== Additional commit/push info (type your notes, end with an empty line) ===")
    lines = []
    try:
        while True:
            line = input("> ")
            if line.strip() == "":
                break
            lines.append(line)
    except EOFError:
        pass
    return "\n".join(lines).strip()


def read_header():
    return input("Enter commit header (short, e.g. 'Fix AVIF animation freeze'): ") or "Commit"


def read_body():
    print("Enter commit body (empty line or EOF to finish):")
    lines = []
    try:
        while True:
            line = input("> ")
            if line.strip() == "":
                break
            lines.append(line)
    except EOFError:
        pass
    return "\n".join(lines) or "No body provided"


def find_opencode_session_id(title):
    try:
        res = subprocess.run(
            [AI_CLI, "session", "list", "--format", "json", "-n", "20"],
            capture_output=True,
            text=True,
        )
        if res.returncode == 0 and res.stdout.strip():
            sessions = json.loads(res.stdout)
            if isinstance(sessions, list):
                for s in sessions:
                    if isinstance(s, dict) and s.get("title") == title and s.get("id"):
                        return s["id"]
    except Exception:
        pass

    db_path = os.path.join(os.path.expanduser("~"), ".local", "share", "opencode", "opencode.db")
    if os.path.isfile(db_path):
        try:
            with sqlite3.connect(db_path) as db:
                row = db.execute(
                    "SELECT id FROM session WHERE title = ? ORDER BY time_updated DESC LIMIT 1",
                    (title,),
                ).fetchone()
                if row:
                    return row[0]
        except Exception:
            pass
    return None


def cleanup_opencode_session(title):
    session_id = find_opencode_session_id(title)
    if not session_id:
        return
    try:
        subprocess.run(
            [AI_CLI, "session", "delete", session_id],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
    except Exception:
        pass


def do_push(manual=False, additional=""):
    print("=== Updating submodules ===")
    subprocess.run(["git", "submodule", "update", "--remote", "--init"], check=True)
    
    config = get_config()
    apply_submodule_sparse_checkout(config)
    download_remote_files(config)
    
    print("=== Staging all changes ===")
    subprocess.run(["git", "add", "-A"], check=True)
    
    if manual:
        print("=== Manual commit ===")
        header = read_header()
        body = read_body()
        msg = f"{header}\n\n{body}".strip()
        subprocess.run(["git", "commit", "-m", msg], check=True)
        subprocess.run(["git", "push"], check=True)
        print("=== Done ===")
        return
    
    print("=== Running AI committer ===")
    
    run_title = f"[COMMIT_PIPELINE:{uuid.uuid4().hex[:8]}]"
    cmd = [AI_CLI] + AI_CMD.split() + ["--title", run_title]
    if AI_MODEL:
        model = f"{AI_MODEL}#{AI_VARIANT}" if AI_VARIANT and "#" not in AI_MODEL else AI_MODEL
        cmd.extend(["--model", model])

    prompt = f"[COMMIT_PIPELINE]\nFollow the workflow in '{INSTRUCTIONS_PATH}'."
    if additional:
        # Prioritized user-provided context: takes precedence over anything the
        # AI infers from the diff/session data.
        prompt += (
            "\n\nUser-provided context about this commit/push (PRIORITIZED - "
            "treat this as the user's intent for what to commit and what the "
            "commit messages should emphasize):\n"
            f"{additional}"
        )

    cmd.append(prompt)
    subprocess.run(cmd, check=True)
    cleanup_opencode_session(run_title)
    print("=== Done ===")

def do_netlify():
    config = get_config()
    apply_submodule_sparse_checkout(config)
    
    if "netlify:/" in config:
        print("=== Deleting root-excluded files for Netlify ===")
        for pattern in config["netlify:/"]:
            if os.path.isdir(pattern):
                shutil.rmtree(pattern, ignore_errors=True)
            elif os.path.exists(pattern):
                os.remove(pattern)
    print("=== Done ===")

if __name__ == "__main__":
    if len(sys.argv) < 2:
        print("Usage: python .agents/skills/commit-pipeline/scripts/commit-pipeline.py [push|netlify] [-x] [-a]")
        sys.exit(1)
        
    command = sys.argv[1]
    manual = "-x" in sys.argv[2:]
    additional = "-a" in sys.argv[2:]
    
    if command == "push":
        info = read_additional_info() if additional else ""
        do_push(manual=manual, additional=info)
    elif command == "netlify":
        do_netlify()
    else:
        print(f"Unknown command: {command}")
        sys.exit(1)
