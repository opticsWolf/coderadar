# Plan — Git writes that behave like Git

Status: Phase 1 implemented (unreleased), 2027-01-01. Base: v0.20.5
(`0399ecf`). Phases 2 to 5 are not implemented yet.

## 1. Why

Craie, the CodeRadar plugin for Weave, offers Create Branch and Commit to
people and to agents. It uses CodeRadar for branches. It still runs the user's
`git` for commits, because `commit` in `core_indexer/src/fs/git_write.rs` skips
what people rely on, above all the repository's hooks. Once phases 1 to 3 are
done, Craie can drop its own Git code (`plugins/craie/src/git.rs` in
weave-plugins), which is the reference for the behaviour wanted here.

## 2. What is missing today

Found by reading the code. Items marked **seen** were also seen in a test.

### Switch and branches

| # | Today | Effect |
|---|---|---|
| S1 | `switch_branch` checks out the whole target tree with `overwrite_existing`, also when the new tree equals the old one. **Seen** | Every tracked file gets a new time stamp. Cargo, make and editors take the whole project for changed. A new branch on the same commit should touch no file at all. |
| S2 | `branch_full` accepts a name that starts with `-`, such as `--force`. **Seen** | `git branch` refuses it. Other programs read it as an option. |
| S3 | No check for an unfinished merge, rebase, cherry-pick or revert | HEAD moves away while `MERGE_HEAD` stays. The next commit becomes a merge on the wrong branch. |
| S4 | A branch that is checked out in another worktree can be switched to | Two worktrees then move the same branch. `git switch` refuses this. |
| S5 | No "create and switch" in one step | A caller has to create, try to switch, and delete the branch again when that is refused. Craie does this now. |
| S6 | A `refs/coderadar/backup/*` ref is written for every switch and commit and never removed | They pile up, and keep old objects from being collected. |

### Commit

| # | Today | Effect |
|---|---|---|
| C1 | Hooks never run (`hooks_run: false`) | Formatting, tests and message rules of the repository are skipped without a word. |
| C2 | Never signs (`signed: false`), also with `commit.gpgSign = true` | Repositories that require signatures refuse the push. |
| C3 | Without a configured author it uses `CodeRadar <coderadar@localhost>` | The history gets an invented author. Git stops and says what to set. |
| C4 | With `paths`, the index is written new from the committed tree | What the user had staged in other files is no longer staged. |
| C5 | With `paths`, the bytes on disk are stored as they are | `core.autocrlf`, `.gitattributes` and filters such as LFS are not applied: CRLF files and whole LFS files end up in the history. |
| C6 | With `paths` on Windows, the file mode is always "not executable" | A committed script loses its executable bit. |
| C7 | Commits on a detached HEAD and during a merge or rebase, with one parent | The commit is easily lost, or the merge loses its second parent. |
| C8 | An unchanged tree still makes a commit | Empty commits. |
| C9 | No way to say "everything that changed" | `paths: None` means the index. |

## 3. Decisions to make first

1. **Who runs the hooks.** Recommended: CodeRadar starts them itself, the way
   Git does. Calling the `git` program for commits would be less work, but then
   CodeRadar needs Git installed, and it has avoided that so far.
2. **Signing.** Recommended: call the configured `gpg.program` or `ssh-keygen`.
   Until phase 4 is done, a commit that should be signed is refused with a clear
   error, never made unsigned.
3. **Backup refs.** Recommended: none for a switch, which loses nothing. For
   the others, keep the newest 50.

## 4. Phases

Each phase can be released on its own.

### Phase 1 — Switch touches only what differs (S1 to S6) — done (unreleased)

- Same tree: move HEAD and nothing else. Leave the index file alone.
- Different trees: remove, add and overwrite only the paths in
  `changed_tree_paths`, and update only their index entries.
- Refuse a name that starts with `-` in `branch_full`.
- New errors `MergeInProgress`, `RebaseInProgress`, `CherryPickInProgress` and
  `RevertInProgress`, from one helper that the other writes use as well.
- Refuse a branch that another worktree has checked out (`ProtectedRef:`).
- `GitSwitchParams` gets `create: bool` and `start_point`. Everything is checked
  before the first write, so a refusal leaves no branch behind.

Tests: time stamps of unchanged files stay the same; a staged file stays
staged; a linked worktree; each unfinished operation; a local change in the way.

### Phase 2 — Commit stores what Git would store (C3 to C9)

- Build the tree from a temporary index, with the filters of the repository.
  The user's own index is then updated for the committed paths only.
- Keep the file mode of files that are already tracked on Windows.
- New errors `GitAuthorMissing`, `DetachedHead` and `NothingToCommit`.
- `GitCommitParams` gets `all: bool`. Giving both `all` and `paths` is an error.

Tests: another staged file stays staged; `autocrlf` and a `.gitattributes`
filter give the same blob as `git add`; an executable file stays executable.

### Phase 3 — Hooks (C1)

- Run `pre-commit`, `prepare-commit-msg`, `commit-msg` and `post-commit`, from
  `core.hooksPath` or the common Git folder, also in a linked worktree.
- Give them what Git gives them: the top folder as working folder,
  `GIT_INDEX_FILE` with the temporary index, `GIT_DIR`, and no terminal. Read
  the index and the message file again afterwards, as a hook may change both.
- On Windows start them with the `sh` of Git for Windows. When there is none,
  refuse the commit and say so. A hook is never skipped silently.
- Stop a hook after a time limit (setting `[git].hook_timeout_s`, default 600)
  or when the caller cancels, together with everything it started.
- Keep at most 8 KiB of its output. A refusal is `CommitRejected:` with that
  output, and leaves branch, index and files as they were.
- `hooks_run` lists the hooks that ran. A dry run lists those that would run.
- No option to skip hooks. Agents use this API too.
- Hooks are programs of the repository. They run only when `[git].allow_write`
  is on, which is off by default.
- Afterwards also for merges, reverts, cherry-picks and rebases
  (`pre-merge-commit`, `post-checkout`, `post-merge`, `post-rewrite`).

Tests: a hook that refuses, changes the message, changes a file and stages it,
runs too long, prints too much, and a repository with `core.hooksPath`.

### Phase 4 — Signing (C2)

- Read `commit.gpgSign`, `gpg.format`, `user.signingKey` and `gpg.program`.
- Sign with OpenPGP and SSH. A failure stops the commit, `SigningFailed:`.
- `signed` tells the truth in the report.

Tests: an SSH key made for the test, checked with `git verify-commit`.

### Phase 5 — The same everywhere

CLI, MCP tools, the Python package and the skill packs offer the new options
and errors. The docs say what a commit does and does not run.

## 5. Done when

- The Git tests of Craie (`plugins/craie/tests/git.rs`) pass with CodeRadar
  doing the commit, including `branch_create_leaves_unchanged_files_alone`,
  which is switched off until phase 1.
- Craie's own Git code is gone.
