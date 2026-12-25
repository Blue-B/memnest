#!/usr/bin/env python3
"""Ask several local memory tools the same questions. Standard library only.

    python3 benchmarks/compare/run.py --work /tmp/compare --tools memnest \\
        --memnest ~/.local/bin/memnest --model-cache ~/.memnest/models
    python3 benchmarks/compare/run.py --work /tmp/compare --tools mempalace,mempalace-gemma \\
        --mempalace-bin /path/to/venv/bin
    python3 benchmarks/compare/run.py --work /tmp/compare --tools deja,atuin \\
        --deja /path/to/deja --atuin /path/to/atuin

Public passages are written as Claude Code session files, one session per passage.
Every tool imports the same files into its own empty home directory and answers
through the interface an agent uses: its MCP server, or POST /search for memnest.
A question counts as found when a returned result belongs to the right session.
"""

import argparse
import csv
import json
import pathlib
import random
import re
import shutil
import sqlite3
import statistics
import subprocess
import sys
import time
import urllib.request
import uuid

HUB = "https://huggingface.co/datasets"
SOURCES = {
    "belebele-en.jsonl": f"{HUB}/facebook/belebele/resolve/main/data/eng_Latn.jsonl",
    "belebele-ko.jsonl": f"{HUB}/facebook/belebele/resolve/main/data/kor_Hang.jsonl",
    "kosqa-corpus.jsonl": f"{HUB}/taeminlee/Ko-StrategyQA/resolve/main/corpus.jsonl",
    "kosqa-queries.jsonl": f"{HUB}/taeminlee/Ko-StrategyQA/resolve/main/queries.jsonl",
    "kosqa-dev.tsv": f"{HUB}/taeminlee/Ko-StrategyQA/resolve/main/qrels/dev.tsv",
}
# question language, passage language -> corpus
SETS = {"en-en": "belebele", "ko-ko": "kosqa", "ko-en": "belebele"}
SESSION = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-5[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}")
QUESTIONS = 300
PAGE = 5
CWD = "/work/bench"


def new_id(text):
    return str(uuid.uuid5(uuid.NAMESPACE_URL, text))


def write_session(folder, key, text, n):
    session, user, reply = new_id(key), new_id(key + "u"), new_id(key + "a")
    base = {
        "sessionId": session,
        "cwd": CWD,
        "version": "2.1.358",
        "gitBranch": "main",
        "isSidechain": False,
        "userType": "external",
        "timestamp": f"2026-11-{n % 28 + 1:02d}T{n % 24:02d}:{n % 60:02d}:00.000Z",
    }
    rows = [
        {**base, "type": "user", "uuid": user, "parentUuid": None, "message": {"role": "user", "content": text}},
        {
            **base,
            "type": "assistant",
            "uuid": reply,
            "parentUuid": user,
            "message": {"id": "msg_" + reply[:8], "type": "message", "role": "assistant", "content": [{"type": "text", "text": "Noted."}]},
        },
    ]
    lines = "".join(json.dumps(row, ensure_ascii=False) + "\n" for row in rows)
    (folder / f"{session}.jsonl").write_text(lines, encoding="utf-8")


def prepare(work):
    """Download the data once and write sessions and questions."""
    data = work / "data"
    data.mkdir(parents=True, exist_ok=True)
    for name, url in SOURCES.items():
        if not (data / name).exists():
            urllib.request.urlretrieve(url, data / name)

    def rows(name):
        return [json.loads(line) for line in (data / name).open(encoding="utf-8")]

    pick = random.Random(1225)
    corpora, questions = {}, {}

    passages = {row["_id"]: f"{row['title']}\n{row['text']}" for row in rows("kosqa-corpus.jsonl")}
    wording = {row["_id"]: row["text"] for row in rows("kosqa-queries.jsonl")}
    right = {}
    with (data / "kosqa-dev.tsv").open(encoding="utf-8") as handle:
        for row in csv.DictReader(handle, delimiter="\t"):
            right.setdefault(row["query-id"], set()).add(row["corpus-id"])
    asked = pick.sample(sorted(right), QUESTIONS)
    needed = set().union(*(right[q] for q in asked))
    others = pick.sample([p for p in passages if p not in needed], 2000 - len(needed))
    corpora["kosqa"] = {p: passages[p] for p in pick.sample([*sorted(needed), *others], 2000)}
    questions["ko-ko"] = [(wording[q], right[q]) for q in asked]

    english = rows("belebele-en.jsonl")
    korean = {(row["link"], row["question_number"]): row["question"] for row in rows("belebele-ko.jsonl")}
    ids = {}
    for row in english:
        ids.setdefault(row["flores_passage"], f"p{len(ids)}")
    corpora["belebele"] = {key: text for text, key in ids.items()}
    asked = pick.sample(english, QUESTIONS)
    questions["en-en"] = [(row["question"], {ids[row["flores_passage"]]}) for row in asked]
    questions["ko-en"] = [(korean[row["link"], row["question_number"]], {ids[row["flores_passage"]]}) for row in asked]

    for corpus, texts in corpora.items():
        folder = work / "corpora" / corpus / ".claude" / "projects" / "-work-bench"
        if not folder.exists():
            folder.mkdir(parents=True)
            for n, (key, text) in enumerate(texts.items()):
                write_session(folder, f"{corpus}/{key}", text, n)
    return {
        name: [(text, {new_id(f"{SETS[name]}/{key}") for key in keys}) for text, keys in items]
        for name, items in questions.items()
    }


class Mcp:
    """The part of an MCP stdio client that a tool call needs."""

    def __init__(self, command, env):
        self.process = subprocess.Popen(command, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, encoding="utf-8")
        self.last = 0
        self.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "compare", "version": "1"}})
        self.send({"method": "notifications/initialized"})

    def send(self, message):
        self.process.stdin.write(json.dumps({"jsonrpc": "2.0", **message}, ensure_ascii=False) + "\n")
        self.process.stdin.flush()

    def request(self, method, params):
        self.last += 1
        self.send({"id": self.last, "method": method, "params": params})
        for line in self.process.stdout:
            if line.startswith("{") and (reply := json.loads(line)).get("id") == self.last:
                return reply["result"]
        raise RuntimeError(f"{method}: the server closed the connection")

    def tool(self, name, arguments):
        content = self.request("tools/call", {"name": name, "arguments": arguments})["content"]
        return "\n".join(part.get("text", "") for part in content)

    def close(self):
        self.process.terminate()
        self.process.wait()


def sessions_in(text):
    return list(dict.fromkeys(SESSION.findall(text)))


def run_quietly(command, env, log):
    with log.open("a") as out:
        subprocess.run([str(part) for part in command], env=env, check=True, stdin=subprocess.DEVNULL, stdout=out, stderr=out)


# Each tool is a generator: it imports the sessions, yields a function that
# returns session IDs for a question, and stops its server when resumed.


def memnest(args, home, env):
    data = home / ".memnest"
    data.mkdir(mode=0o700, exist_ok=True)
    if args.model_cache and not (data / "models").exists():
        shutil.copytree(args.model_cache, data / "models", symlinks=True)
    url = "http://127.0.0.1:3994"
    with (home / "log.txt").open("a") as log:
        server = subprocess.Popen([args.memnest, "--data-dir", data, "--port", "3994"], env=env, stdout=log, stderr=log)
    while True:
        try:
            urllib.request.urlopen(url + "/health").close()
            break
        except OSError:
            if server.poll() is not None:
                raise
            time.sleep(0.2)
    projects = home / ".claude" / "projects"
    run_quietly([args.memnest, "--data-dir", home / "watch", "watch", "--url", url, "--path", projects, "--backfill", "--once"], env, home / "log.txt")
    db = sqlite3.connect(f"file:{data}/memory.db?mode=ro", uri=True)
    session = {key: json.loads(meta)["session_id"] for key, meta in db.execute("select id, metadata from chunks")}
    db.close()

    def ask(question):
        body = json.dumps({"query": question, "cwd": CWD, "n_results": PAGE}).encode()
        request = urllib.request.Request(url + "/search", body, {"content-type": "application/json"})
        with urllib.request.urlopen(request) as reply:
            return list(dict.fromkeys(session[row["id"]] for row in json.load(reply)["results"]))

    yield ask
    server.terminate()
    server.wait()


def mempalace(args, home, env, model="minilm"):
    folder = home / ".claude" / "projects" / "-work-bench"
    binary = args.mempalace_bin / "mempalace"
    run_quietly([binary, "init", folder, "--yes", "--no-llm", "--embedding-model", model], env, home / "log.txt")
    run_quietly([binary, "mine", folder, "--mode", "convos", "--direct"], env, home / "log.txt")
    server = Mcp([args.mempalace_bin / "mempalace-mcp"], env)
    yield lambda question: sessions_in(server.tool("mempalace_search", {"query": question[:250], "limit": PAGE}))
    server.close()


def mempalace_gemma(args, home, env):
    return mempalace(args, home, env, "embeddinggemma")


def deja(args, home, env):
    env = {**env, "DEJA_OFFLINE": "1"}
    run_quietly([args.deja, "index"], env, home / "log.txt")
    server = Mcp([args.deja, "mcp"], env)
    yield lambda question: sessions_in(server.tool("deja", {"q": question, "limit": PAGE}))
    server.close()


def atuin(args, home, env):
    config = home / ".config" / "atuin"
    config.mkdir(parents=True, exist_ok=True)
    (config / "config.toml").write_text("auto_sync = false\nupdate_check = false\n[daemon]\nenabled = true\nautostart = true\n[threads]\nenabled = true\n")
    run_quietly([args.atuin, "threads", "import", "--harness", "claude-code"], env, home / "log.txt")
    server = Mcp([args.atuin, "mcp"], env)

    # Its tool asks for words instead of a sentence, one per term.
    def ask_raw(question):
        return server.tool("atuin_threads_search", {"terms": re.findall(r"\w+", question), "limit": PAGE})

    while "Try again" in ask_raw("the"):
        time.sleep(1)
    db = sqlite3.connect(f"file:{home}/.atuin/data/threads.db?mode=ro", uri=True)
    session = {bytes(key).hex(): value for key, value in db.execute("select atuin_id, session_id from sessions")}
    db.close()
    yield lambda question: [session[key] for key in re.findall(r"^\d+\. .*?  ([0-9a-f]{32})  \(", ask_raw(question), re.M)]
    server.close()
    subprocess.run([args.atuin, "daemon", "stop"], env=env, capture_output=True, check=False)


TOOLS = {"memnest": memnest, "mempalace": mempalace, "mempalace-gemma": mempalace_gemma, "deja": deja, "atuin": atuin}


def share(ranks, page):
    return round(100 * sum(0 < rank <= page for rank in ranks) / len(ranks), 1)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--work", type=pathlib.Path, required=True, help="folder for data and scratch homes")
    parser.add_argument("--tools", default="memnest", help="comma-separated: " + ", ".join(TOOLS))
    parser.add_argument("--sets", default=",".join(SETS), help="comma-separated: " + ", ".join(SETS))
    parser.add_argument("--memnest", type=pathlib.Path)
    parser.add_argument("--model-cache", type=pathlib.Path, help="copy memnest's model from here instead of downloading it")
    parser.add_argument("--mempalace-bin", type=pathlib.Path, help="folder with mempalace and mempalace-mcp")
    parser.add_argument("--deja", type=pathlib.Path)
    parser.add_argument("--atuin", type=pathlib.Path)
    parser.add_argument("--limit", type=int, default=QUESTIONS, help="ask only the first N questions")
    parser.add_argument("--out", type=pathlib.Path, help="append one JSON line per tool and set")
    args = parser.parse_args()
    args.work = args.work.resolve()
    questions = prepare(args.work)

    for tool in args.tools.split(","):
        for name in args.sets.split(","):
            corpus = SETS[name]
            home = args.work / "homes" / f"{tool}-{corpus}"
            if not home.exists():
                shutil.copytree(args.work / "corpora" / corpus, home)
            # Nothing outside this home is read or written.
            env = {"HOME": str(home), "XDG_RUNTIME_DIR": str(home), "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8"}
            steps = TOOLS[tool](args, home, env)
            ask = next(steps)
            ask("warm-up")
            ranks, times = [], []
            for question, right in questions[name][: args.limit]:
                started = time.perf_counter()
                found = ask(question)[:PAGE]
                times.append(time.perf_counter() - started)
                ranks.append(next((n for n, key in enumerate(found, 1) if key in right), 0))
            next(steps, None)
            row = {"tool": tool, "set": name, "questions": len(ranks), "first": share(ranks, 1), "first5": share(ranks, 5), "median_ms": round(1000 * statistics.median(times)), "ranks": ranks}
            print({key: value for key, value in row.items() if key != "ranks"}, flush=True)
            if args.out:
                with args.out.open("a") as out:
                    out.write(json.dumps(row) + "\n")


if __name__ == "__main__":
    sys.exit(main())
