# CI recipes: PR briefs and policy gates

CodeRadar's Issue & PR Intelligence is **offline and forge-agnostic**. The
commands below read the local Git repository through pure `gix` and the code
graph; they never call GitHub/GitLab APIs and never need tokens. Posting to a
forge stays a thin outer shell step using `gh` or `glab`. (`coderadar pr create`
and `issue create` can file on GitHub from a workstation; see the README. In CI
the separate step keeps write tokens away from code under review.)

For a useful diff, check out enough history that the merge-base with the target
branch exists (`fetch-depth: 0` in GitHub Actions). `pr brief` and `pr check`
default `--base` to `main`/`master` (or the checked-out branch), but on pull
requests pass `origin/${{ github.base_ref }}` explicitly.

## GitHub Actions: gate + sticky PR brief

```yaml
name: PR intelligence

on:
  pull_request:
    types: [opened, synchronize, reopened]

permissions:
  contents: read
  pull-requests: write

jobs:
  pr-intelligence:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0

      - name: Install CodeRadar
        run: |
          # Use the released binary/wheel, or build from source:
          # cargo install --path rust/coderadar --locked
          python -m pip install coderadar-rs

      - name: Pre-PR policy gate
        id: check
        run: |
          coderadar pr check \
            --base "origin/${{ github.base_ref }}" \
            --head HEAD \
            --strict \
            --format text
        # Exits 1 on fail; warn mode exits 0. Set `mode = "warn"` in
        # [pr.check] or omit --strict for an advisory-only rollout.

      - name: Render semantic PR brief
        if: always()
        run: |
          coderadar pr brief \
            --base "origin/${{ github.base_ref }}" \
            --head HEAD \
            --format md > brief.md
          cat brief.md >> "$GITHUB_STEP_SUMMARY"

      - name: Upsert sticky PR comment
        if: always()
        env:
          GH_TOKEN: ${{ github.token }}
          PR_NUMBER: ${{ github.event.pull_request.number }}
        run: |
          marker='<!-- coderadar-pr-brief -->'
          body="$(cat brief.md)"
          comment_id=$(gh api \
            "repos/${{ github.repository }}/issues/${PR_NUMBER}/comments" \
            --paginate --jq ".[] | select(.body | startswith(\"${marker}\")) | .id" \
            | head -n 1)
          if [ -n "$comment_id" ]; then
            gh api -X PATCH \
              "repos/${{ github.repository }}/issues/comments/${comment_id}" \
              -f body="${marker}"$'\n'"${body}" > /dev/null
          else
            gh api -X POST \
              "repos/${{ github.repository }}/issues/${PR_NUMBER}/comments" \
              -f body="${marker}"$'\n'"${body}" > /dev/null
          fi

      - name: Upload findings as JSON
        if: always()
        run: |
          coderadar pr check \
            --base "origin/${{ github.base_ref }}" \
            --head HEAD \
            --format json > pr-check.json || true
          coderadar issue from-diff \
            --base "origin/${{ github.base_ref }}" \
            --head HEAD \
            --format json > issue-drafts.json || true

      - uses: actions/upload-artifact@v4
        if: always()
        with:
          name: coderadar-pr-intelligence
          path: |
            brief.md
            pr-check.json
            issue-drafts.json
```

Notes:

- `--strict` promotes warnings to failures. `[pr.check]` in
  `.coderadar.toml` can also set `mode = "fail"` to gate CI without the flag.
- Configure the rules in the repository so local and CI runs agree:

  ```toml
  [pr.check]
  max_new_unresolved = 0
  allow_public_breaks = false
  blast_radius_warn_threshold = 5.0
  forbid_new_cycles = true
  mode = "warn"   # or "fail" to require zero findings in CI
  ```

- `issue from-diff` turns each finding into a ready-to-file `IssueDraft`
  carrying `policy_finding`; use it to open follow-up issues via a separate
  trusted step (`gh issue create --body-file -`), or hand the JSON to an agent.
- `brief.md` / `pr-check.json` use the stable `schema_version = 1` contract
  with deterministic ordering and explicit `truncated` / `truncation` metadata.
  Use `--max-items` to bound large diffs in comments.

## Minimal local or generic CI step

```bash
# Gate only (exit 1 on failure when --strict or mode = "fail")
coderadar pr check --base origin/main --strict

# Human-readable brief
coderadar pr brief --base origin/main --format md

# Machine-readable contracts
coderadar pr brief --base origin/main --format json > brief.json
coderadar pr check --base origin/main --format json > check.json
coderadar issue from-diff --base origin/main --max-drafts 20 --format json > drafts.json
```

## GitLab CI (MR description example)

```yaml
pr-intelligence:
  image: python:3.12
  before_script:
    - pip install coderadar-rs
    - git fetch origin "$CI_MERGE_REQUEST_TARGET_BRANCH_NAME" --depth=0 || true
  script:
    - coderadar pr check --base "origin/$CI_MERGE_REQUEST_TARGET_BRANCH_NAME" --strict
    - coderadar pr brief --base "origin/$CI_MERGE_REQUEST_TARGET_BRANCH_NAME" --format md > brief.md
  artifacts:
    when: always
    paths: [brief.md]
```

`coderadar issue draft --at FILE:LINE` and `--trace -` are also useful in issue
triage or crash-report bots: `gh issue create --body-file -` / `glab issue
create` stays the only network step.
