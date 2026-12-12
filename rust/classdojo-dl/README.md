# classdojo-dl

Archives ClassDojo story posts (text, photos and videos) into one folder per day.

```
classdojo-dl [--since YYYY-MM-DD] [--until YYYY-MM-DD] [--days N] [--full] [--dry-run] [-v|-q] [--session-file PATH] <DIR>
```

Install with `just install-classdojo-dl`, or from the repo's flake as
`packages.<system>.classdojo-dl` (see [NixOS](#nixos)).

## Output

```
DIR/
  .classdojo-dl.json # checkpoint: when the last complete run started
  .classdojo-dl.lock # held while a run uses DIR
  2026-12-03/
    143559.md        # the post: ID, time, sender, class, text, embedded media
    143559_01.jpg
    143559_02.jpg
    143559_03.mp4
```

- Dates and times are in `America/Montreal`, wherever the tool runs. The
  time zone database is compiled into the binary.
- Each post is named by its local time (`HHMMSS`). Its media files are
  numbered in the order they appear in the post.
- Each `.md` starts with front matter recording the ClassDojo post ID
  (`---` / `id: ...` / `---`). That is how a later run knows which post a
  name belongs to.
- If several posts share the same day and second (for example the same story
  posted to two of your child's classes), the first one seen gets `143559`
  and the others `143559-2`, `143559-3`, and so on. A post keeps its name on
  every later run, and no other post ever takes it.
- Every file's modified time is set to the post's time.

## Repeat runs

- Each run walks the requested date range and skips media files that already
  exist. Nothing is ever deleted.
- A post's `.md` file is rewritten when the teacher edits the post.
- With no date flags, a run resumes from the checkpoint in
  `DIR/.classdojo-dl.json`: it covers the day before the last complete run
  onwards, so a scheduled run walks only a couple of days of the feed and
  catches up by itself after missed runs. The extra day picks up posts edited
  shortly after they were saved; edits made later than that are not seen.
- With no checkpoint (a new or emptied `DIR`), or with `--full`, the whole
  history is fetched.
- The checkpoint only advances when a run exits 0, so files that failed to
  download are retried by the next run. Dry runs read it but never update
  it; runs with `--since`, `--until` or `--days` ignore it.
- Only one run at a time may use `DIR`; another run exits with code 2. The
  lock is an OS file lock, so it also holds on NFS.
- Known limitations:
  - If a teacher inserts a photo in the middle of an old post, the new photo
    is not downloaded and the last photo is saved twice.
  - Deleting a post's `.md` by hand frees its name. A later post from the
    same second could then take it and treat the leftover media as its own.

## Login

- Credentials come from `CLASSDOJO_EMAIL` and `CLASSDOJO_PASSWORD`. In a
  terminal, it prompts for anything missing.
- ClassDojo emails you on every login, so the session cookies are cached in
  `$XDG_STATE_HOME/classdojo-dl/session.json` (default
  `~/.local/state/classdojo-dl/session.json`, mode 0600). The tool logs in
  again only when the cached session is rejected, and prints a notice to
  stderr when it does (unless `-q`).
- `--dry-run` still logs in if needed and updates the session cache, so the
  next real run doesn't trigger another login email.
- If ClassDojo asks for a one-time code, run the tool once in a terminal to
  enter it. Cron runs then reuse the cached session.

## Exit codes

| Code | Meaning |
| ---- | ------- |
| 0 | Success |
| 1 | Some media files failed to download (listed on stderr) |
| 2 | Login failed, unexpected API response, or another fatal error |

By default it prints one summary line. `-v` adds one line per file, and `-q`
prints only errors.

## NixOS

Add the flake as an input and install the package:

```nix
# flake.nix
inputs.utility-belt.url = "github:jonfk/utility-belt";

# configuration.nix (with inputs passed through specialArgs)
environment.systemPackages = [
  inputs.utility-belt.packages.${pkgs.stdenv.hostPlatform.system}.classdojo-dl
];
```

To run it on a schedule, use a systemd timer. The env file holds
`CLASSDOJO_EMAIL=...` and `CLASSDOJO_PASSWORD=...`, for example from sops-nix
or agenix. `StateDirectory` creates `/var/lib/classdojo-dl`, owned by `User`,
to hold the session cache across runs. With no date flags, each run resumes
from the archive's checkpoint. The tmpfiles rule creates the archive
directory, since `User` can't create it under the root-owned `/srv`, and keeps
it private to that user.

```nix
systemd.tmpfiles.rules = [ "d /srv/classdojo 0700 jon users -" ];

systemd.services.classdojo-dl = {
  description = "Archive ClassDojo story posts";
  serviceConfig = {
    Type = "oneshot";
    User = "jon";
    EnvironmentFile = "/run/secrets/classdojo-dl.env";
    StateDirectory = "classdojo-dl";
    ExecStart = "${inputs.utility-belt.packages.${pkgs.stdenv.hostPlatform.system}.classdojo-dl}/bin/classdojo-dl -q --session-file /var/lib/classdojo-dl/session.json /srv/classdojo";
  };
};

systemd.timers.classdojo-dl = {
  wantedBy = [ "timers.target" ];
  timerConfig = {
    OnCalendar = "*-*-* 19:00:00";
    Persistent = true;
  };
};
```

Run the same command once in a terminal as that user, with the same
`--session-file`, to fetch the whole history and to enter a one-time login
code if ClassDojo asks for one. The timer then reuses the cached session and
resumes from the checkpoint that run leaves.

## How it talks to ClassDojo

ClassDojo has no public API. This uses the same endpoints as the parent web
app at home.classdojo.com:

- `POST /api/session?duration=long` with `{login, password}` (plus `code`
  when a one-time code is required) to log in.
- `GET /api/session` to check whether the cached session is still valid.
- `GET /api/storyFeed?includePrivate=true[&before=<timestamp>]`, which returns
  posts newest first and pages backwards through `_links.next.href`.

Photo and video URLs in the feed are signed CloudFront links that expire
after about a day, so media is downloaded in the same run that reads the
feed. If ClassDojo changes the response shape in a way that removes fields
the tool needs, the run fails with exit code 2 instead of silently saving
less.
