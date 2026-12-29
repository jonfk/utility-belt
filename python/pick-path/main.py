import argparse
import base64
import os
from pathlib import Path
import shutil
import subprocess
import sys


def pick(roots: list[Path]) -> list[Path]:
    fd = shutil.which("fd") or shutil.which("fdfind")
    if not fd:
        raise FileNotFoundError("Install fd (or fdfind) to search for paths.")

    hidden = False
    query = ""
    while True:
        search = [
            fd, "--print0", "--color=never", "--absolute-path", "--no-require-git",
            "--type=file", "--type=directory", "--type=symlink",
        ]
        if hidden:
            search.extend(["--hidden", "--no-ignore"])
        action = "hide" if hidden else "show"
        picker = [
            "fzf", "--read0", "--print0", "--multi", "--print-query", "--query", query,
            "--bind=ctrl-h:print(toggle-hidden)+accept",
            f"--header=Ctrl-H: {action} hidden and ignored | Tab: select | Enter: copy",
        ]
        # Keep paths out of shell commands, including when switching modes.
        with subprocess.Popen([*search, "--", "", *roots], stdout=subprocess.PIPE) as scan:
            try:
                result = subprocess.run(picker, stdin=scan.stdout, stdout=subprocess.PIPE)
            finally:
                # A selection or cancellation can arrive before fd finishes.
                scan_status = scan.poll()
                if scan_status is None:
                    scan.terminate()

        if result.returncode == 130:
            return []
        if result.returncode not in (0, 1):
            result.check_returncode()
        if scan_status:
            scan.check_returncode()

        # fzf prints the query first, even when Ctrl-H is pressed with no matches.
        query, *items = os.fsdecode(result.stdout).split("\0")
        if items and items[0] == "toggle-hidden":
            hidden = not hidden
            continue
        return [Path(item).resolve(strict=True) for item in items if item]


def copy_paths(paths: list[Path]) -> None:
    data = os.fsencode(",".join(map(str, paths)))
    if os.environ.get("SSH_TTY"):
        with open("/dev/tty", "wb") as tty:
            tty.write(b"\033]52;c;" + base64.b64encode(data) + b"\a")
        return

    if sys.platform == "darwin":
        command = ["pbcopy"]
    elif os.environ.get("WAYLAND_DISPLAY") and shutil.which("wl-copy"):
        command = ["wl-copy"]
    elif shutil.which("xclip"):
        command = ["xclip", "-selection", "clipboard"]
    elif shutil.which("xsel"):
        command = ["xsel", "--clipboard", "--input"]
    else:
        raise FileNotFoundError("Install wl-copy (Wayland), xclip or xsel (X11).")
    subprocess.run(command, input=data, check=True)


def main() -> int:
    parser = argparse.ArgumentParser(description="Find files and directories and copy their paths.")
    parser.add_argument("directories", type=Path, nargs="+", help="directories to search")
    args = parser.parse_args()
    try:
        roots = [path.expanduser().resolve() for path in args.directories]
        for root in roots:
            if not root.is_dir():
                parser.error(f"not a directory: {root}")
        paths = pick(roots)
        if paths:
            copy_paths(paths)
    except (OSError, subprocess.CalledProcessError) as error:
        print(f"pick-path: {error}", file=sys.stderr)
        return 1
    except KeyboardInterrupt:
        return 130
    return 0


if __name__ == "__main__":
    sys.exit(main())
