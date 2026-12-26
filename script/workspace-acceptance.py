"""在隔离的本地 daemon 上用内置 fake 引擎验收 README 示例、项目工作树、角色重载与任务档案。"""

import json
import os
import re
import subprocess
import tarfile
import tempfile
import time
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
BINARY = ROOT / "target/debug/banzi"


class WorkspaceAcceptance(unittest.TestCase):
    def setUp(self):
        self.assertTrue(BINARY.is_file(), "请先执行 cargo build")
        scratch = ROOT / "tmp"
        scratch.mkdir(exist_ok=True)
        temp = tempfile.TemporaryDirectory(prefix="ws-", dir=scratch)
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)
        self.env = dict(os.environ, TMPDIR=temp.name, TMP=temp.name, TEMP=temp.name,
                        GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
        for key in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR",
                    "GIT_OBJECT_DIRECTORY", "GIT_CONFIG_PARAMETERS", "GIT_CONFIG_COUNT"):
            self.env.pop(key, None)
        self.socket = self.base / "ctl.sock"
        self.log = (self.base / "daemon.log").open("w")
        self.addCleanup(self.log.close)
        config = self.base / "config"
        self.cli = [BINARY, "--config-dir", config, "--data-dir", self.base / "data"]
        (config / "teams").mkdir(parents=True)
        seed = self.base / "seed"
        seed.mkdir()
        self.git(seed, "init", "-b", "main")
        self.git(seed, "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                 "commit", "--allow-empty", "-m", "Initialize demo")

        # 直接复用文档代码块。替换示例地址后才允许连接，避免误用现有实例。
        text = (ROOT / "README.md").read_text()
        demo = text[text.index("下面的 `demo`"):]
        settings, team, script = re.findall(r"```(?:toml|json)\n(.*?)\n```", demo, re.S)[:3]
        self.assertIn('socket = "~/.local/state/banzi/control.sock"', settings)
        self.assertIn('listen = "127.0.0.1:8765"', settings)
        self.assertIn('repo.url = "~/src/banzi-demo"', team)
        settings = settings.replace('"~/.local/state/banzi/control.sock"', json.dumps(str(self.socket)))
        (config / "config.toml").write_text(settings.replace("127.0.0.1:8765", "127.0.0.1:0"))
        (config / "teams/demo.toml").write_text(team.replace('"~/src/banzi-demo"', json.dumps(str(seed))))
        (config / "member.json").write_text(script)
        self.command(*self.cli, "config", "check")

    def command(self, *args, ok=True):
        result = subprocess.run(args, text=True, capture_output=True, cwd=self.base,
                                env=self.env, timeout=30)
        self.assertEqual(result.returncode == 0, ok, (args, result.stderr, result.stdout[:500]))
        return result.stdout if ok else result.stderr

    def git(self, cwd, *args):
        return self.command("git", "-C", cwd, *args).strip()

    def tasks(self, *args):
        return json.loads(self.command(*self.cli, "--json", "tasks", *args))

    def worktrees(self, team="demo"):
        page = json.loads(self.command(*self.cli, "--json", "teams", "worktrees", team))
        self.assertEqual(page["team"], team)
        return page["items"]

    def start(self):
        process = subprocess.Popen([*self.cli, "serve"], env=self.env, cwd=self.base,
                                   stdout=self.log, stderr=self.log)
        self.addCleanup(self.stop, process)
        deadline = time.monotonic() + 15
        while process.poll() is None and time.monotonic() < deadline:
            if self.socket.exists():
                self.command(*self.cli, "--json", "status")
                return process
            time.sleep(.05)
        self.fail((self.base / "daemon.log").read_text()[-1600:])

    def stop(self, process):
        if process.poll() is not None:
            return
        try:
            self.command(*self.cli, "restart")
            self.assertEqual(process.wait(timeout=15), 0)
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=15)

    def wait_status(self, task, matches):
        deadline = time.monotonic() + 15
        while True:
            tree = self.tasks("status", task)
            if matches(tree):
                return tree
            if time.monotonic() >= deadline:
                self.fail(f"任务状态未达到预期 {tree['task']}")
            time.sleep(.1)

    def test_role_reload(self):
        with (self.base / "config/config.toml").open("a") as global_config:
            global_config.write('\n[mcp.notes]\ncommand = "unavailable-test-service"\n')
        self.start()

        def cli(*args):
            return json.loads(self.command(*self.cli, "--json", *args))

        def instance():
            row, = cli("roles", "instances", "demo", "reader")
            return row

        def replace(row):
            targets = [{"session": row["session"], "expected": row["expected"]}]
            result, = cli("roles", "reload", "demo", "reader", json.dumps(targets))
            return result

        task = self.tasks("create", "--team", "demo", "核对项目角色")["id"]
        card = self.tasks("assign", task, "reader", "--brief", "只做一次")
        self.wait_status(task, lambda t: t["assignments"][0]["state"] == "done"
                         and all(s["turn"] == "idle" for s in t["sessions"]))
        original = instance()
        self.assertFalse(original["needs_reload"])
        self.assertEqual(original["task"], task)
        project = self.base / "config/teams/demo.toml"
        draft = self.base / "draft.toml"
        prompt = "只核对本次提交的结论。"
        draft.write_text(project.read_text() + f'\nsystem_prompt = "{prompt}"\n')
        args = ["prompts", "preview", "demo", "reader", "--scenario", "member",
                "--task", task, "--assignment", card["assignment"]]
        self.assertIn(prompt, cli(*args, "--draft", draft)["system_prompt"])
        self.assertNotIn(prompt, cli(*args)["system_prompt"])

        # 草稿、写盘、重读和主动重载是四个独立动作。
        project.write_text(draft.read_text())
        self.assertEqual(instance(), original)
        self.assertEqual(cli("reload")["broken_teams"], [])
        changed = instance()
        self.assertTrue(changed["needs_reload"])
        self.assertEqual(changed["session"], original["session"])
        self.assertEqual([item["field"] for item in changed["changes"]], ["system_prompt"])
        self.assertNotIn(prompt, json.dumps(changed, ensure_ascii=False))
        self.assertEqual(replace(original)["error"]["code"], "stale_target")
        result = replace(changed)
        self.assertEqual(result["status"], "reloaded")
        self.assertEqual(replace(changed)["error"]["code"], "stale_target")
        fresh = instance()
        self.assertEqual(fresh["session"], result["new_session"])
        self.assertNotEqual(fresh["session"], original["session"])
        self.assertFalse(fresh["needs_reload"])
        self.assertEqual((fresh["task"], fresh["cycle"], fresh["turn"], fresh["assignment"]),
                         (task, 1, None, None))
        self.assertEqual(len(self.tasks("status", task)["assignments"]), 1)

        # fake 引擎不支持外部服务。保留角色选择并报告冲突，原实例继续运行。
        conflict = draft.read_text() + 'mcp = ["notes"]\n'
        project.write_text(conflict)
        self.assertEqual(cli("reload")["broken_teams"], [])
        preview, blocked = cli(*args), instance()
        self.assertEqual(preview["capabilities"]["mcp"], [])
        for view in (preview, blocked):
            self.assertTrue(any(i["code"] == "capability_conflict" and i["field"] == "mcp"
                                for i in view["issues"]))
        self.assertTrue(blocked["needs_reload"])
        self.assertIsNone(blocked["expected"])
        self.assertEqual(blocked["session"], fresh["session"])
        self.assertEqual(project.read_text(), conflict)
        project.write_text(draft.read_text())
        self.assertEqual(cli("reload")["broken_teams"], [])
        self.assertFalse(instance()["needs_reload"])
        self.tasks("finish", task, "--summary", "角色重载已核对")

    def test_project_worktrees(self):
        # 相同来源、不同分支的两个项目，工作树必须按项目归属独立核对。
        seed = self.base / "seed"
        self.git(seed, "branch", "archive/stable")
        config = self.base / "config/teams/demo.toml"
        other = config.read_text().replace('name = "demo"', 'name = "other"')
        config.with_name("other.toml").write_text(other)
        config.write_text(config.read_text().replace(
            "[superagent]", 'repo.branch = "archive/stable"\nrepo.meta_branch = "notes/private"\n[superagent]'))
        self.start()
        main, meta = self.worktrees()
        self.assertEqual([main["branch"], meta["branch"]], ["archive/stable", "notes/private"])
        public = Path(main["path"]) / "public"
        other_main, _ = self.worktrees("other")
        self.assertEqual(other_main["branch"], "main")
        self.assertNotEqual(main["path"], other_main["path"])
        (Path(other_main["path"]) / "public/same.txt").write_text("另一个项目")
        self.assertEqual(self.worktrees("other")[0]["changed"], 1)
        with (Path(main["path"]) / ".git/info/exclude").open("a") as ignored:
            ignored.write("\n/public/same.txt\n")
        (public / "same.txt").write_text("只含忽略项")
        self.assertEqual(self.worktrees()[0]["changed"], 0)

        # 只有公开目录失效。显式重读后项目整体不可用，修复后重新读取。
        moved = public.with_name("moved")
        public.rename(moved)
        main, meta = self.worktrees()
        self.assertEqual(main["error"]["code"], "public_missing")
        self.assertNotIn("changed", main)
        self.assertEqual(meta["changed"], 0)
        reload = json.loads(self.command(*self.cli, "--json", "reload"))
        self.assertEqual([item["team"] for item in reload["broken_teams"]], ["demo"])
        self.command(*self.cli, "--json", "teams", "worktrees", "demo", ok=False)
        self.assertFalse(public.exists())
        self.assertEqual(self.worktrees("other")[0]["changed"], 1)
        moved.rename(public)
        # 资料分支上的同名文件不是技能来源，也不要求必须为目录。
        (Path(meta["path"]) / "skills").write_text("项目资料")
        self.assertEqual(json.loads(self.command(*self.cli, "--json", "reload"))["broken_teams"], [])
        main, meta = self.worktrees()
        self.assertEqual([main["changed"], meta["changed"]], [0, 1])

    def test_workspace(self):
        server = self.start()
        info = self.tasks("create", "--team", "demo", "本地试跑")
        task, root = info["id"], Path(info["task_dir"])
        self.assertEqual(info["cycle"], 1)
        self.assertEqual(self.git(root, "branch", "--show-current"), "task/" + task)
        self.git(root, "config", "--local", "user.name", "Test")
        self.git(root, "config", "--local", "user.email", "test@example.invalid")
        card = self.tasks("assign", task, "reader", "--brief", "验证分派和结果上报")
        self.wait_status(task, lambda t: t["assignments"][0]["state"] == "done")
        report = self.tasks("result", card["assignment"])
        self.assertIn("演示任务已执行", json.dumps(report, ensure_ascii=False))
        shared = root / "shared/报告 #1.md"
        shared.write_text("第一轮手工核对")
        self.tasks("finish", task, "--summary", "本地试跑完成")
        done = self.tasks("status", task)
        self.assertEqual(done["task"]["state"], "done")
        self.assertIsNone(done["reopen_preview"]["blocked"])
        view = self.tasks("worktree-changes", task)
        self.assertTrue(view["unborn"])
        self.assertFalse(view["archive"]["pending"])
        self.assertIn(".banzi/task.json", view["paths"])
        paths = [arg for path in view["paths"] for arg in ("--path", path)]
        commit = self.tasks("commit-worktree", task, "--expected-cycle", "1", *paths,
                            "--message", "Save task", "--preview", view["preview"])["commit"]
        self.assertEqual(self.git(root, "status", "--porcelain"), "")
        self.assertEqual(self.git(root, "rev-list", "--parents", "HEAD"), commit)
        (root / "shared/ignored.log").write_text("忽略项不应计入任务改动")
        with (root.parent.parent / "main/.git/info/exclude").open("a") as ignored:
            ignored.write("\n/shared/ignored.log\n")
        _, _, closed = self.worktrees()
        self.assertEqual((closed["task"], closed["head"], closed["status"], closed["changed"]),
                         (task, commit, "done", 0))
        publish = ["publish", task, "shared/报告 #1.md", "reports/报告 #1.md", "--expected-cycle", "1"]
        preview = self.tasks(*publish)
        target = root.parent.parent / "main/public/reports/报告 #1.md"
        self.assertFalse(target.exists())
        self.tasks(*publish, "--preview", preview["preview"])
        self.assertEqual(target.read_bytes(), shared.read_bytes())
        self.assertIn(".banzi/task.json", self.git(root, "status", "--porcelain"))
        self.assertGreater(self.worktrees()[2]["changed"], 0)
        first = self.tasks("archive", task)
        self.stop(server)

        self.start()
        reopened = self.tasks("reopen", task, "--expected-cycle", "1", "--reason", "记录新一轮")
        self.assertEqual((reopened["id"], reopened["cycle"]), (task, 2))
        self.assertIsNone(reopened["superagent_session"])
        _, _, current_tree = self.worktrees()
        self.assertEqual((current_tree["task"], current_tree["path"], current_tree["status"]),
                         (task, closed["path"], "running"))
        self.command(*self.cli, "tasks", "finish", task, "--expected-cycle", "1",
                     "--summary", "旧请求", ok=False)
        self.tasks("add-requirement", task, "补测移动端", "--expected-cycle", "2",
                   "--done-criteria", "附复核结果")
        current = self.tasks("status", task)
        self.assertEqual(current["task"]["state"], "running")
        self.assertEqual(current["sessions"], done["sessions"])
        self.assertEqual(current["deliveries"], done["deliveries"])
        message = ["prompt-member", task, "reader", "继续对话", "--expected-cycle", "2",
                   "--idempotency-key", "cli-cycle2-1"]
        sent = self.tasks(*message)
        self.assertEqual(sent, self.tasks(*message))
        self.assertNotIn(sent["session"], {s["id"] for s in done["sessions"]})
        self.wait_status(task, lambda t: all(s["turn"] == "idle" for s in t["sessions"]))
        self.tasks("finish", task, "--expected-cycle", "2", "--summary", "第二次通过")
        self.assertFalse(self.tasks("check-archive", task)["archive"]["pending"])
        final = self.tasks("status", task)
        self.assertEqual([c["summary"] for c in final["completion_history"]], ["本地试跑完成", "第二次通过"])
        self.assertEqual(len(final["assignments"]), 1)
        self.assertEqual(len(final["requirements"]), 1)
        self.assertEqual(self.git(root, "rev-parse", "HEAD"), commit)
        for cycle, item in enumerate([first, self.tasks("export", task)], 1):
            with tarfile.open(item["path"]) as archive:
                self.assertFalse(any(".git" in Path(name).parts for name in archive.getnames()))
                snapshot = json.load(archive.extractfile(task + "/.banzi/task.json"))
                self.assertEqual(snapshot["cycle"], cycle)
                self.assertEqual(archive.extractfile(task + "/shared/报告 #1.md").read(), shared.read_bytes())


if __name__ == "__main__":
    unittest.main()
