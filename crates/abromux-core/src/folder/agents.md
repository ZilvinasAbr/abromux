# AbroMux workspace

This folder is a scoped workspace made by AbroMux. Do your work here, not in
the projects' own folders elsewhere on this machine.

To work on a project, check it out into this folder first:

    abromux folder add <path-to-project> [--branch <name>]

For a git repo that makes a worktree here on a new branch (`ws/<folder>` by
default), so the original checkout and its branch stay untouched. A folder
that isn't a git repo is copied. `abromux folder list` shows what is checked
out; `abromux folder repos` lists git repos it knows of on this machine.

Commit in the worktrees as usual: the commits land in the original repo.

## Working in repositories

Each checked-out repo has its own `AGENTS.md` / `CLAUDE.md` and skills,
which an agent started here at the root doesn't load. For work in a repo,
start a subagent and tell it to first read that repo's `AGENTS.md` /
`CLAUDE.md` (and the files they import), then to run its commands from the
repo's folder. One subagent per repo; you join the results.

## Pinned tabs

Pin the tabs this work is about (a ticket's or merge request's page, a
terminal running a long task), so they show under the workspace in the
sidebar: `abromux tab pin [--surface <ref>]`. Closing a pinned tab only
hides it. `abromux tab list` lists them; `abromux tab unpin --surface <ref>`
unpins one that's no longer part of the work.

## Resources outside this folder

When the workspace is done, everything made for it is removed, so keep track
of what you make outside this folder:

- `docker compose` stacks are named after this workspace already
  (`$COMPOSE_PROJECT_NAME`); keep it, don't pass `-p` or set `name:`.
- Give anything you `docker run` / `docker volume create` / `docker network
  create` the label `--label abromux.workspace=$COMPOSE_PROJECT_NAME`.
- Write anything else down in `.abromux/resources.md`, one line each: what
  it is and the command that removes it (a database or user on a shared
  server, a cloud bucket, a `brew services` entry, a launchd job, a
  long-running process, a port forward…).

`abromux folder resources` shows what has been recorded and found.
