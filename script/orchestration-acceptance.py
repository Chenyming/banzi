"""生成隔离的任务看板验收项目，默认只建仓和检查配置。"""
import argparse
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
ROLES = {
    "lead": "依据任务目标和成员职责逐卡派发，跟踪交接与报告",
    "backend": "Python 服务与 SQLite 迁移",
    "frontend": "网页交互和无障碍",
    "review": "审查改动并报告风险",
    "testing": "自动化回归与集成验证",
    "curator": "整理项目长期记忆并提交草稿",
}
ADAPTERS = {"fake": "fake", "codex": "codex-app-server", "agy": "agy-headless", "pi": "pi"}
GOAL = ("给清单应用增加已完成标志和筛选。保留已有数据，增加迁移、网页交互和自动化测试。"
        "前后端在外部目录 source 分别实现，安排审查、协助和修订。核对前协调共享源码的修改顺序，在 shared/ 交付测试报告，提交由我决定。")
FILES = {
    "schema.sql": "CREATE TABLE IF NOT EXISTS items(id INTEGER PRIMARY KEY, title TEXT NOT NULL);\n",
    "app.py": """from http.server import SimpleHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
import sqlite3


def items(db):
    db.executescript(Path('schema.sql').read_text())
    return [dict(id=i, title=t) for i, t in db.execute('SELECT id,title FROM items ORDER BY id')]


class Handler(SimpleHTTPRequestHandler):
    def do_GET(self):
        if self.path != '/items':
            return super().do_GET()
        with sqlite3.connect('local.sqlite') as db:
            data = json.dumps(items(db)).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.end_headers()
        self.wfile.write(data)


if __name__ == '__main__':
    HTTPServer(('127.0.0.1', 8119), Handler).serve_forever()
""",
    "index.html": """<!doctype html><html lang="zh"><meta charset="utf-8"><title>清单</title>
<h1>清单</h1><ul></ul><script>
fetch('/items').then(r => r.json()).then(rows => rows.forEach(item => {
  const li = document.createElement('li')
  li.textContent = item.title
  document.querySelector('ul').append(li)
}))
</script></html>
""",
    "test_app.py": """import sqlite3
import unittest
from app import items


class Items(unittest.TestCase):
    def test_existing_rows(self):
        with sqlite3.connect(':memory:') as db:
            self.assertEqual(items(db), [])
            db.execute("INSERT INTO items(title) VALUES ('回归测试')")
            self.assertEqual(items(db)[0]['title'], '回归测试')
""",
    ".gitignore": "__pycache__/\nlocal.sqlite*\n",
}


def initialize(engine, model, binary):
    base = Path(tempfile.mkdtemp(prefix="board-", dir=ROOT / "tmp"))
    print(base, flush=True)
    # 业务代码与 banzi 数据仓库分开，防止在空的成员目录误跑零项测试。
    repo = base / "seed"
    source = base / "source"
    source.mkdir()
    for name, content in FILES.items():
        (source / name).write_text(content, encoding="utf-8")
    subprocess.run([sys.executable, "-B", "-m", "unittest"], cwd=source, check=True)
    repo.mkdir()
    for path, title in ((source, "Initialize checklist fixture"), (repo, "Initialize task data")):
        for arguments in [["init", "-q", "-b", "main"], ["add", "."],
                          ["-c", "user.name=Acceptance", "-c", "user.email=test@example.invalid",
                           "commit", "--allow-empty", "-qm", title]]:
            subprocess.run(["git", *arguments], cwd=path, check=True)
    config = base / "config"
    (config / "teams").mkdir(parents=True)
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    content = (f'[gateway]\nlisten="127.0.0.1:{port}"\nsocket={json.dumps(str(base / "cli.sock"))}\n'
               f'[engines.test]\nadapter="{ADAPTERS[engine]}"\n')
    if engine in ("codex", "agy"):
        content += f'command="{engine}"\n'
    for role, description in ROLES.items():
        content += f'[agents.{role}]\nengine="test"\ndescription="{description}"\n'
        if model:
            content += f'model={json.dumps(model)}\n'
    (config / "config.toml").write_text(content + '[superagent]\nagent="lead"\n')
    team = ('name="acceptance"\n'
            f'[repo]\nurl={json.dumps(str(repo))}\nbranch="main"\n'
            '[repo.commands]\ncheck="python3 -B -m unittest"\n'
            f'[roots.source]\npath={json.dumps(str(source))}\nmax_access="write"\n')
    for member in ROLES:
        if member == "lead":
            continue
        if member == "curator":
            team += '[memory_curator]\nagent="curator"\n'
            continue
        team += f'[[members]]\nid="{member}"\nagent="{member}"\n'
        if member == "review":
            team += 'add_dirs={source="read"}\n'
        else:
            team += 'add_dirs={source="write"}\ntools=["check"]\n'
    team += '[[tools]]\nname="check"\ndescription="运行源码目录的自动化回归"\ncommand="check"\nworkdir="root:source"\n'
    (config / "teams/acceptance.toml").write_text(team)
    (base / "run.json").write_text(json.dumps(dict(engine=engine, model=model, goal=GOAL,
        binary=str(binary.resolve()), result="尚未执行模型验收"), ensure_ascii=False, indent=2))
    return base


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", choices=ADAPTERS, default="fake")
    parser.add_argument("--model")
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/banzi")
    parser.add_argument("--run", type=Path, help="已有验收目录")
    parser.add_argument("command", nargs=argparse.REMAINDER, help="转发给隔离 daemon 的命令")
    args = parser.parse_args()
    scratch = ROOT / "tmp"
    scratch.mkdir(exist_ok=True)
    for key in ["TMP", "TEMP", "TMPDIR"]:
        os.environ[key] = str(scratch)
    if args.run:
        base = args.run.resolve()
        if base.parent != scratch or not base.name.startswith("board-"):
            parser.error("仅接受 tmp/board-* 验收目录")
    else:
        if args.command:
            parser.error("先创建验收目录，随后用 --run 执行命令")
        base = initialize(args.engine, args.model, args.binary)
    settings = json.loads((base / "run.json").read_text())
    cmd = args.command or ["config", "check"]
    if cmd == ["start"]:
        cmd = ["tasks", "create", "--team", "acceptance", "--driver", "superagent", settings["goal"]]
    cli = [str(args.binary.resolve()), "--config-dir", str(base / "config"),
           "--data-dir", str(base / "data"), "--json", *cmd]
    if cmd == ["serve"]:
        os.execv(cli[0], cli)
    result = subprocess.run(cli, stdout=subprocess.PIPE)
    sys.stdout.buffer.write(result.stdout)
    with (base / "checks.ndjson").open("a") as log:
        log.write(json.dumps(dict(command=cmd, exit_code=result.returncode,
                                  stdout=result.stdout.decode(errors="replace")), ensure_ascii=False) + "\n")
    sys.exit(result.returncode)


if __name__ == "__main__":
    main()
