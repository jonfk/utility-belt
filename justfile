# List all available recipes (default)
default:
    @just --choose

# Install git-worktree-utils using uv
install-git-worktree-utils:
    cd python/git-worktree-utils && uv tool install --reinstall .

# Install prune-openapi using uv
install-prune-openapi:
    cd python/prune-openapi && uv tool install --reinstall .

# Install pi-docker using uv
install-pi-docker:
    cd python/pi-docker && uv tool install --reinstall .

# Install tmuxp-lite using uv
install-tmuxp-lite:
    cd python/tmuxp-lite && uv tool install --reinstall .

# Build the pi-docker Docker image
build-pi-docker:
    pi-docker build

# Install git-smart-branch-delete using uv
install-git-smart-branch-delete:
    cd python/git-smart-branch-delete && uv tool install --reinstall .

# Install git-smart-push using uv
install-git-smart-push:
    cd python/git-smart-push && uv tool install --reinstall .

# Install start-ssh-proxy script
install-start-ssh-proxy:
    mkdir -p ~/.local/bin
    ln -sf $(pwd)/sh/start-ssh-proxy.sh ~/.local/bin/start-ssh-proxy

# Install sync-github-keys script
install-sync-github-keys:
    mkdir -p ~/.local/bin
    ln -sf $(pwd)/sh/sync-github-keys.sh ~/.local/bin/sync-github-keys

# Install whos-listening-ports script
install-whos-listening-ports:
    mkdir -p ~/.local/bin
    ln -sf $(pwd)/sh/whos-listening-ports.sh ~/.local/bin/whos-listening-ports

# Install organize-files-into-dirs-by-date script
install-organize-files-into-dirs-by-date:
    mkdir -p ~/.local/bin
    ln -sf $(pwd)/python/organize-files-into-dirs-by-date.py ~/.local/bin/organize-files-into-dirs-by-date

# Install beautiful-mermaid CLI
install-beautiful-mermaid:
    cd ts/beautiful-mermaid && bun install && bun run build
    mkdir -p ~/.local/bin
    ln -sf $(pwd)/ts/beautiful-mermaid/dist/beautiful-mermaid ~/.local/bin/beautiful-mermaid

# Install utility-belt manager script
install-utility-belt:
    mkdir -p ~/.local/bin
    chmod +x $(pwd)/sh/utility-belt.sh
    ln -sf $(pwd)/sh/utility-belt.sh ~/.local/bin/utility-belt

# Install codex-notify script and audio assets
install-codex-notify:
    mkdir -p ~/.local/bin
    mkdir -p ~/.local/share/codex-notify
    chmod +x $(pwd)/python/codex-notify.py
    cp -f $(pwd)/python/codex-notify/* ~/.local/share/codex-notify/
    ln -sf $(pwd)/python/codex-notify.py ~/.local/bin/codex-notify

# Install ghostty-session-manager using cargo
install-ghostty-session-manager:
    cargo install --path rust/ghostty-session-manager --locked --force

# Install classdojo-dl using cargo
install-classdojo-dl:
    cargo install --path rust/classdojo-dl --locked --force

# Install tab-triage: builds the extension, then the binary that embeds it. Run `tab-triage setup` afterwards.
install-tab-triage:
    cd rust/tab-triage/extension && pnpm install --frozen-lockfile && pnpm run build
    cargo install --path rust/tab-triage --locked --force

# Install codex-commit using cargo and install runtime assets
install-codex-commit:
    cargo install --path rust/codex-commit --locked --force
    mkdir -p ~/.local/share/codex-commit
    cp -f $(pwd)/rust/codex-commit/assets/commit-proposal.schema.json ~/.local/share/codex-commit/commit-proposal.schema.json

# Install yt-transcript script
install-yt-transcript:
    mkdir -p ~/.local/bin
    chmod +x $(pwd)/python/yt-transcript.py
    ln -sf $(pwd)/python/yt-transcript.py ~/.local/bin/yt-transcript
