#!/usr/bin/env python3
import importlib.util
import json
import pathlib
import stat
import tempfile
import unittest
from unittest import mock

MODULE_PATH = pathlib.Path(__file__).with_name("setup-clients.py")
spec = importlib.util.spec_from_file_location("setup_clients", MODULE_PATH)
assert spec is not None and spec.loader is not None
setup_clients = importlib.util.module_from_spec(spec)
spec.loader.exec_module(setup_clients)


def read_json(path):
    try:
        return json.loads(path.read_text())
    except (OSError, UnicodeError, json.JSONDecodeError) as error:
        raise AssertionError(f"invalid test JSON at {path}: {error}") from error


class SetupClientsTest(unittest.TestCase):
    def test_merge_is_idempotent_and_restore_is_exact(self):
        with tempfile.TemporaryDirectory() as directory:
            home = pathlib.Path(directory)
            original = '{"keep": {"user": true}}\n'
            (home / ".claude").mkdir()
            (home / ".claude.json").write_text(original)
            binary = pathlib.Path("/opt/Memnest Tools/memnest")
            manifest = setup_clients.configure(home, binary, "http://127.0.0.1:3111", True)
            self.assertIsNotNone(manifest)
            claude = read_json(home / ".claude.json")
            self.assertTrue(claude["keep"]["user"])
            self.assertEqual(claude["mcpServers"]["memnest"]["url"], "http://127.0.0.1:3111/mcp")
            settings = read_json(home / ".claude" / "settings.json")
            hook_command = settings["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"]
            self.assertEqual(hook_command, "'/opt/Memnest Tools/memnest' hook --url http://127.0.0.1:3111")
            manifest_doc = read_json(manifest)
            self.assertTrue(all(entry["post_sha256"] for entry in manifest_doc["files"]))
            self.assertEqual(stat.S_IMODE(manifest.stat().st_mode), 0o600)
            self.assertEqual(stat.S_IMODE(manifest.parent.stat().st_mode), 0o700)
            self.assertEqual(stat.S_IMODE((manifest.parent / "setup-clients.py").stat().st_mode), 0o700)
            self.assertTrue(all(stat.S_IMODE(pathlib.Path(entry["backup"]).stat().st_mode) == 0o600 for entry in manifest_doc["files"]))
            first_manifest = manifest.read_text()
            self.assertIsNone(setup_clients.configure(home, binary, "http://127.0.0.1:3111", True))
            self.assertEqual(manifest.read_text(), first_manifest)
            setup_clients.restore(manifest)
            self.assertEqual((home / ".claude.json").read_text(), original)
            self.assertFalse((home / ".claude" / "settings.json").exists())
            self.assertFalse((home / ".cursor" / "mcp.json").exists())
            self.assertFalse((home / ".codex" / "config.toml").exists())
            self.assertFalse((home / ".codex" / "hooks.json").exists())

    def test_claude_entry_names_its_transport(self):
        for before in ({}, {"mcpServers": {"memnest": {"url": "http://127.0.0.1:3111/mcp"}}}):
            with self.subTest(before=before), tempfile.TemporaryDirectory() as directory:
                home = pathlib.Path(directory)
                (home / ".claude.json").write_text(json.dumps(before))
                setup_clients.configure(home, pathlib.Path("/opt/memnest"), "http://127.0.0.1:3111", True)
                entry = read_json(home / ".claude.json")["mcpServers"]["memnest"]
                self.assertEqual(entry, {"type": "http", "url": "http://127.0.0.1:3111/mcp"})

    def test_windows_hook_command_runs_in_git_bash_and_cmd(self):
        binary = pathlib.PureWindowsPath(r"C:\Users\Kim Dev\AppData\Local\memnest\bin\memnest.exe")
        command = setup_clients.command_line([binary.as_posix(), "hook", "--url", "http://127.0.0.1:3111"], windows=True)
        self.assertEqual(command, '"C:/Users/Kim Dev/AppData/Local/memnest/bin/memnest.exe" hook --url http://127.0.0.1:3111')
        plain = pathlib.PureWindowsPath(r"C:\Users\me\AppData\Local\memnest\bin\memnest.exe")
        self.assertEqual(
            setup_clients.command_line([plain.as_posix(), "hook"], windows=True),
            "C:/Users/me/AppData/Local/memnest/bin/memnest.exe hook",
        )

    def test_installs_card_hooks_and_keeps_other_and_older_hooks(self):
        with tempfile.TemporaryDirectory() as directory:
            home = pathlib.Path(directory)
            binary = pathlib.Path("/opt/memnest")
            url = "http://127.0.0.1:3111"
            settings = home / ".claude" / "settings.json"
            settings.parent.mkdir(parents=True)
            other = {"type": "command", "command": "other-tool hook"}
            settings.write_text(json.dumps({"hooks": {"UserPromptSubmit": [{"hooks": [other]}]}}))
            setup_clients.configure(home, binary, url, True)
            cards = "/opt/memnest hook --url http://127.0.0.1:3111"

            def commands(path, event):
                return [h["command"] for g in read_json(path)["hooks"][event] for h in g["hooks"]]

            for path in (settings, home / ".codex" / "hooks.json"):
                self.assertEqual(commands(path, "SessionStart"), [cards])
            self.assertEqual(commands(settings, "UserPromptSubmit"), ["other-tool hook", cards])
            self.assertIn("memnest", read_json(home / ".claude.json")["mcpServers"])
            config = (home / ".codex" / "config.toml").read_text()
            self.assertIn('[mcp_servers.memnest.tools.task_card]\napproval_mode = "approve"', config)
            if setup_clients.tomllib is not None:
                setup_clients.tomllib.loads(config)
            # An entry written by an older setup (--no-recall) is still ours: no duplicate.
            older = "/opt/memnest hook --url http://127.0.0.1:3111 --no-recall"
            settings.write_text(json.dumps({"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": older}]}], "UserPromptSubmit": [{"hooks": [other]}, {"hooks": [{"type": "command", "command": older}]}]}}))
            setup_clients.configure(home, binary, url, True)
            self.assertEqual(commands(settings, "SessionStart"), [older])
            self.assertEqual(commands(settings, "UserPromptSubmit"), ["other-tool hook", older], "existing hooks are never removed or duplicated")

    def test_restore_refuses_later_changes_without_force(self):
        with tempfile.TemporaryDirectory() as directory:
            home = pathlib.Path(directory)
            manifest = setup_clients.configure(home, pathlib.Path("/opt/memnest"), "http://127.0.0.1:3111", True)
            (home / ".claude.json").write_text('{"changed_after_setup": true}\n')
            with self.assertRaisesRegex(ValueError, "changed after setup"):
                setup_clients.restore(manifest)
            self.assertTrue((home / ".cursor" / "mcp.json").exists())
            setup_clients.restore(manifest, force=True)
            self.assertFalse((home / ".claude.json").exists())
            self.assertFalse((home / ".cursor" / "mcp.json").exists())

    def test_malformed_config_is_rejected_before_any_write(self):
        for path, invalid, message in (
            (pathlib.Path(".claude/settings.json"), "not json", "could not read JSON config"),
            (pathlib.Path(".codex/config.toml"), 'model = "unterminated', "could not read TOML config"),
        ):
            if path.suffix == ".toml" and setup_clients.tomllib is None:
                continue  # covered by test_without_tomllib_existing_codex_config_is_left_alone
            with self.subTest(path=path), tempfile.TemporaryDirectory() as directory:
                home = pathlib.Path(directory)
                (home / ".claude").mkdir()
                original = '{"existing": true}\n'
                (home / ".claude.json").write_text(original)
                target = home / path
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(invalid)
                with self.assertRaisesRegex(ValueError, message):
                    setup_clients.configure(home, pathlib.Path("/opt/memnest"), "http://127.0.0.1:3111", True)
                self.assertEqual((home / ".claude.json").read_text(), original)
                self.assertFalse((home / ".memnest").exists())

    def test_existing_memnest_entries_are_not_overwritten(self):
        with tempfile.TemporaryDirectory() as directory:
            home = pathlib.Path(directory)
            (home / ".claude").mkdir()
            (home / ".claude.json").write_text(json.dumps({"mcpServers": {"memnest": {"url": "http://custom/mcp"}}}))
            (home / ".codex").mkdir()
            (home / ".codex" / "config.toml").write_text('[mcp_servers.memnest]\nurl = "http://custom/mcp"\n')
            setup_clients.configure(home, pathlib.Path("/opt/memnest"), "http://127.0.0.1:3111", True)
            self.assertEqual(read_json(home / ".claude.json")["mcpServers"]["memnest"]["url"], "http://custom/mcp")
            self.assertIn("http://custom/mcp", (home / ".codex" / "config.toml").read_text())

    def test_without_tomllib_codex_is_extended_only_when_nothing_can_clash(self):
        for original, extended in (
            ('model = "o3"\n', True),
            ('[mcp_servers.other]\nurl = "http://other/mcp"\n', True),
            ('mcp_servers = { other = { url = "http://other/mcp" } }\n', False),
            ('[mcp_servers]\nmemnest = { url = "http://custom/mcp" }\n', False),
        ):
            with self.subTest(original=original), tempfile.TemporaryDirectory() as directory:
                home = pathlib.Path(directory)
                config = home / ".codex" / "config.toml"
                config.parent.mkdir()
                config.write_text(original)
                with mock.patch.object(setup_clients, "tomllib", None):
                    setup_clients.configure(home, pathlib.Path("/opt/memnest"), "http://127.0.0.1:3111", True)
                after = config.read_text()
                self.assertEqual("[mcp_servers.memnest]" in after, extended)
                self.assertTrue(after.startswith(original))
                if not extended:
                    self.assertEqual(after, original)
                if setup_clients.tomllib is not None:
                    setup_clients.tomllib.loads(after)

    def test_remove_takes_out_only_memnest(self):
        other_hook = {"hooks": [{"type": "command", "command": "other-tool hook"}]}
        with tempfile.TemporaryDirectory() as directory:
            home = pathlib.Path(directory)
            (home / ".claude").mkdir()
            (home / ".codex").mkdir()
            (home / ".claude.json").write_text(json.dumps({"mcpServers": {"other": {"url": "http://other/mcp"}}}))
            (home / ".claude" / "settings.json").write_text(json.dumps({"hooks": {"UserPromptSubmit": [other_hook]}}))
            codex = 'model = "o3"\n\n[mcp_servers.other]\nurl = "http://other/mcp"\n'
            (home / ".codex" / "config.toml").write_text(codex)
            setup_clients.configure(home, pathlib.Path("/opt/memnest"), "http://127.0.0.1:3111", True)
            # What an agent writes after setup has to survive.
            claude = read_json(home / ".claude.json")
            claude["oauthAccount"] = {"id": 1}
            (home / ".claude.json").write_text(json.dumps(claude))
            setup_clients.remove(home)
            setup_clients.remove(home)
            self.assertEqual(read_json(home / ".claude.json"), {"mcpServers": {"other": {"url": "http://other/mcp"}}, "oauthAccount": {"id": 1}})
            self.assertEqual(read_json(home / ".claude" / "settings.json")["hooks"]["UserPromptSubmit"], [other_hook])
            self.assertEqual((home / ".codex" / "config.toml").read_text().rstrip(), codex.rstrip())
            for path in (".claude/settings.json", ".codex/hooks.json", ".cursor/mcp.json"):
                self.assertNotIn("memnest", (home / path).read_text())


if __name__ == "__main__":
    unittest.main()
