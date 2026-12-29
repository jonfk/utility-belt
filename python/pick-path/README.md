# pick-path

Search files and directories under one or more roots with `fd` and `fzf`.
Press **Tab** to mark multiple matches, then **Enter** to copy the canonical
absolute paths, separated by commas. **Esc** cancels without copying.

`fd` skips hidden and ignored entries by default. **Ctrl-H** toggles both
while keeping your query. Switching modes starts a new selection.

## Install

Install `fd` (or `fdfind`) and `fzf` with the `print` action. From the repo root:

```sh
just install-pick-path
pick-path ~/src ~/Documents
```

Copying uses `pbcopy` on macOS, `wl-copy` on Wayland or `xclip`/`xsel` on X11.
In an interactive SSH session, enable OSC 52 clipboard writes in your local
terminal. Terminal multiplexers may also need to allow these sequences.

## Zsh shortcut

Set the search roots once in `~/.zshrc`. This example binds **Ctrl-G**:

```zsh
pick-project-path() {
  zle -I
  command pick-path "$HOME/src" "$HOME/Documents" </dev/tty
  zle reset-prompt
}
zle -N pick-project-path
bindkey '^G' pick-project-path
```

Run `python -m unittest discover -s tests` from this directory to test the
picker and clipboard handoff. The filesystem test uses `fd` or `fdfind`.
