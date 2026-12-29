import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import mock_open, patch

import main


class PickTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("fd") or shutil.which("fdfind"), "requires fd")
    def test_toggle_hidden_and_ignored_keeps_query_across_roots(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            first = root / "a project"
            second = root / "another"
            first.mkdir()
            second.mkdir()
            visible = first / "a file"
            hidden = first / ".hidden"
            ignored = second / "ignored.txt"
            folder = second / "folder"
            folder.mkdir()
            (second / ".gitignore").write_text("ignored.txt\n")
            for path in (visible, hidden, ignored):
                path.touch()

            # Exercise fd, replacing only the interactive fzf session.
            queries = iter(["", "ign"])

            def select(args, stdin, stdout):
                candidates = {Path(os.fsdecode(p)) for p in stdin.read().split(b"\0") if p}
                query = args[args.index("--query") + 1]
                self.assertEqual(query, next(queries))
                if not query:
                    self.assertEqual(candidates, {visible, folder})
                    return subprocess.CompletedProcess(args, 1, b"ign\0toggle-hidden\0")
                self.assertIn(hidden, candidates)
                self.assertIn(ignored, candidates)
                return subprocess.CompletedProcess(args, 0, b"ign\0" + os.fsencode(ignored) + b"\0")

            with patch("main.subprocess.run", side_effect=select):
                self.assertEqual(main.pick([first, second]), [ignored])

    def test_cancel_leaves_clipboard_untouched(self):
        with (
            patch("sys.argv", ["pick-path", "."]),
            patch("main.pick", return_value=[]),
            patch("main.copy_paths") as copy,
        ):
            self.assertEqual(main.main(), 0)
            copy.assert_not_called()

    def test_multiple_paths_use_one_clipboard_write_without_newline(self):
        with (
            patch.dict(os.environ, {"WAYLAND_DISPLAY": "wayland-0"}, clear=True),
            patch("sys.platform", "linux"),
            patch("main.shutil.which", return_value="wl-copy"),
            patch("main.subprocess.run") as run,
        ):
            main.copy_paths([Path("a file"), Path("folder")])
            run.assert_called_once_with(["wl-copy"], input=b"a file,folder", check=True)

    def test_ssh_uses_osc52_instead_of_remote_clipboard(self):
        with (
            patch.dict(os.environ, {"SSH_TTY": "/dev/pts/1"}),
            patch("builtins.open", mock_open()) as tty,
        ):
            main.copy_paths([Path("abc")])
            tty.assert_called_once_with("/dev/tty", "wb")
            tty().write.assert_called_once_with(b"\033]52;c;YWJj\a")
