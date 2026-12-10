---
name: pr-lifecycle
description: Manage the full lifecycle of a GitHub PR from creation to merge. Use when creating PRs, linking issues, managing reviews, and handling follow-ups.
license: AGPL-3.0
compatibility: Requires `gh` CLI authenticated with GitHub.
metadata:
  author: breakdown-rs
  version: "1.2"
---

<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# PR Lifecycle Management

Manage PRs from creation through review to merge, including issue linking, follow-up tracking, and reviewer coordination.

## When to Use

- Creating a new PR
- Need to link issues properly
- Managing reviewer feedback
- Tracking follow-up work

## Prerequisites

- `gh` CLI installed and authenticated
- Changes committed on feature branch

## Workflow

### Step 1: Pre-PR Checklist

Before creating PR, verify:

```bash
# Tests pass
cargo test -p [affected-crates]

# Linting clean
cargo clippy -p [affected-crates]

# Formatting correct
cargo fmt --check

# Architecture tests pass (if applicable)
cargo test -p architecture_tests
```

### Step 2: Create PR with Rich Description

```bash
gh pr create --title "{type}: {description} (issue #{number})" --body "## Summary

[1-2 sentence summary]

Fixes #{issue}

## Problem

[What problem does this solve?]

## Solution

[How does this solve it?]

## Key Changes

- **New [thing]**: [description]
- **Changed [thing]**: [description]
- **Fixed [thing]**: [description]

## Testing

- [What tests were added/updated]
- [Test results]

## Follow-up Issues

- #{issue}: [Description]
- #{issue}: [Description]

## Crate Version Bumps (if applicable)

- \`crate\`: X.Y.Z → X.Y.Z (reason)

---

Co-authored-by: [model] ([provider])"
```

### Step 3: Link Issues

**Note:** Do NOT close the issue in this step. The PR body should contain `Fixes #{issue}` which automatically closes the issue when the PR merges.

**Mark follow-up issues:**

```bash
gh issue comment {followup} --body "Follow-up to issue #{original}. [Description of what this issue tracks]."
```

### Step 4: Manage Reviews

**Request review:**

```bash
gh pr edit {pr} --add-reviewer {username}
```

**Respond to review comments:** full protocol in the `coderabbitai-review`
skill (Steps 4/4b/7/8/9). The short form of it — and it is an order, not a menu:
**reply > resolve > approve.**

| Step | Command | Precondition |
|---|---|---|
| reply | `gh api repos/{owner}/{repo}/pulls/{pr}/comments/{id}/replies -F body=@file` | one status-prefixed reply (`Fixed:` / `Deferred:` / `Not applicable:`) per thread, every round, status word first. `-F`, never `-f` — `-f` posts the literal path |
| resolve **that thread** | `@coderabbitai resolve` posted *inside* the thread | the thread's last message is our status reply; the finding is `Deferred:` **with a tracked issue** or `Not applicable:` **with a reason the bot read**; the reply names the commit (and the issue); the bot keeps re-raising it |
| resolve **all threads** | `@coderabbitai resolve` as a top-level PR comment | `reviewThreads` reports **0 open** — never used to blanket-close a standing objection |
| full re-review | `@coderabbitai full review` | every thread answered. The delta form `@coderabbitai review` re-reads only the new commits and produces no review on a plan without delta reviews |
| approve | `@coderabbitai approve` | 0 open threads **and** CI green with nothing pending **and** the standing review predates the last fix commit (name the commits in the comment) |
| dismiss | `gh api repos/{owner}/{repo}/pulls/{pr}/reviews/{id}/dismissals -X PUT -f message="…" -f event=DISMISS` | owner-only, last resort, and **never silent** — the message names the stale review and the commits that answered it |

`dismiss_stale_reviews: true` is the reason a push costs an approval: it discards
every existing approval, so "approved → one more push" ends `BLOCKED` again with
no new objection attached. Settle the head first, then ask for the approval.

Verify the **state**, not the prose — the bot's own text can say "Review thread
resolved." while GraphQL still reports `isResolved: false`:

```bash
gh api graphql -F owner={owner} -F repo={repo} -F pr={pr} -f query='
  query($owner: String!, $repo: String!, $pr: Int!) {
    repository(owner: $owner, name: $repo) {
      pullRequest(number: $pr) {
        reviewThreads(first: 100) { totalCount nodes { id isResolved path } }
      }
    }
  }' --jq '.data.repository.pullRequest.reviewThreads
    | "totalCount=\(.totalCount) offen=\([.nodes[] | select(.isResolved | not)] | length)"'
```

Never use either command to skip work: the blocklist of shortcut shapes (resolve
before the reply, resolve an in-scope finding instead of fixing it, `Deferred:`
without an issue, `approve` with a red or pending check or in the same round as
the last push, a silent dismissal, a PR-level resolve with an open objection)
lives in the `coderabbitai-review` skill's Guardrails.

### Step 5: Bump Crate Versions & Update Changelogs

When modifying crate APIs, bump versions and update changelogs per ADR-020.

**Version Bump Rules (ADR-020):**

- **MINOR**: Additive public API changes (new traits, new methods, new types)
- **PATCH**: Bug fixes, internal changes, consumption of new infra API
- **MAJOR**: Breaking changes (avoid in major-zero crates)

**Files to update:**

```bash
# 1. Bump version in Cargo.toml
crates/{crate}/Cargo.toml

# 2. Update CHANGELOG.md
crates/{crate}/CHANGELOG.md

# 3. Re-pin dependencies in consuming crates
crates/{consumer}/Cargo.toml  # version = "X.Y.Z"
```

**Changelog format:**

```markdown
## [X.Y.Z] - Unreleased

### Added

- New feature description (issue #{number})

### Changed

- Change description (issue #{number})

### Fixed

- Bug fix description (issue #{number})

- Re-pins \`{crate}\` to X.Y.Z (description; under major-zero semver this is a PATCH/MINOR bump, ADR-020 D2/D3).
```

**Dependency chain example:**

```text
core 0.5.0 (new trait)
  ↓
infra 0.8.0 → 0.9.0 (consumes core, adds new trait)
  ↓
api 0.4.4 → 0.4.5 (consumes infra)
```

**Validation:**

```bash
cargo check --workspace
cargo test -p [affected-crates]
```

### Step 6: Handle CI Failures

```bash
# Check CI status
gh pr checks {pr}

# View failed job logs
gh run view {run-id} --log-failed
```

**Common fixes:**

- Formatting: `cargo fmt`
- Linting: `cargo clippy --fix`
- Tests: Fix failing tests

### Step 7: Merge

```bash
# Merge precondition: no stale CHANGES_REQUESTED decision left standing
gh pr view {pr} --json reviewDecision,mergeStateStatus
gh pr checks {pr}

# Squash merge (default for feature branches) - also deletes local and remote branch
gh pr merge {pr} --squash --delete-branch

# Or merge commit - also deletes local and remote branch
gh pr merge {pr} --merge --delete-branch
```

**Merge message format:**

```text
{type}: {description} (issue #{number})

{Body from PR}

Co-authored-by: [model] ([provider])
```

### Step 8: Post-Merge Cleanup

```bash
# Verify issue closed (branch deletion handled by --delete-branch in Step 7)
gh issue view {issue} --json state
```

## Issue Linking Keywords

Use in PR body to auto-close issues:

- `Fixes #123` - closes issue when PR merges
- `Closes #123` - same as Fixes
- `Resolves #123` - same as Fixes
- `Relates to #123` - links but doesn't close

## Follow-up Issue Template

```markdown
## Summary

[What this follow-up tracks]

## Problem

[Why this wasn't done in the original PR]

## Acceptance Criteria

- [ ] [Criterion 1]
- [ ] [Criterion 2]

## Depends On

- Issue #{prerequisite} must be closed first (PR merged)

## Follow-up from

- PR #{original-pr} review comment {comment-id}
```

## Guardrails

- **Always run tests** before creating PR
- **Use conventional commits** in PR title
- **Write in English**: PR titles, descriptions, commit messages, issue comments, and review replies are written in English — English is the project language for all persistent artifacts (chat/discussion with the user may stay in their language)
- **Link all related issues** properly
- **Track follow-ups** as separate issues
- **Add co-authored-by** to PR and commits
- **Respond to all review comments**
- **Reply > resolve > approve** — the threaded reply is the primary instrument;
  `@coderabbitai resolve` is the escalation for a thread that will not close by
  argument, `@coderabbitai approve` is the last step after every thread is
  closed and CI is green. Neither may skip work (preconditions and blocklist in
  the `coderabbitai-review` skill)
- **Never merge on a stale `CHANGES_REQUESTED`** — resolving threads does not
  clear a review decision; use `@coderabbitai full review`, an owner dismissal
  (named, never silent), or `@coderabbitai approve`
