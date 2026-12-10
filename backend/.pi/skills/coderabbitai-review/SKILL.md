---
name: coderabbitai-review
description: Systematically read, evaluate, and respond to CodeRabbitAI review comments on GitHub PRs. Use when a PR has CodeRabbitAI feedback that needs to be addressed.
license: AGPL-3.0
compatibility: Requires `gh` CLI authenticated with GitHub.
metadata:
  author: breakdown-rs
  version: "1.5"
---

<!-- SPDX-License-Identifier: AGPL-3.0 -->
<!-- Copyright (C) 2024-2026 Breakdown RS Contributors -->
<!-- Co-authored-by: deepseek-v4.1-flash (opencode-go) -->

# CodeRabbitAI Review Response

Systematically process CodeRabbitAI review comments, evaluate their validity,
implement justified fixes, and respond to each comment.

## Core Rule: 1:1 Threaded Replies Are Mandatory — and the Loop Repeats

CodeRabbit tracks resolution **per comment thread**. A single top-level
summary comment ("I addressed everything") does **not** resolve any thread —
the PR stays in `CHANGES_REQUESTED` and the reviewer must run another
approval cycle.

Therefore, for **every** CodeRabbit comment you must post a **threaded reply**
via the GitHub replies endpoint, prefixed with the status vocabulary
(`Fixed:` / `Deferred:` / `Not applicable:`). The top-level re-review request
(Step 6) is **additive** — it is never a substitute for per-comment replies.

**One reply is not the end of a thread.** CodeRabbit almost always answers
your reply — and that answer is a *review finding of its own*: "I'm not
marking the finding as addressed yet", "the fix introduces a lock-order
conflict", "one issue remains", "the finding still applies to the production
path". Replying once and declaring victory is the single most common way to
leave a PR blocked while all threads *look* answered.

The unit of work is therefore the **thread, not the comment**: a thread is
done when **your status-prefixed reply is its last message** (Step 4/4b). Until
then you owe it another round — read the follow-up, verify it against the
current code, fix or rebut it, and reply again with the status word. Expect two
to four rounds on a large change; treat any round that CodeRabbit answers with
a new objection as unfinished work, not as noise.

**One sentence, and it is a hierarchy: reply > resolve > approve.** The reply is
the primary instrument — neither command ever replaces it. `@coderabbitai
resolve` (Step 8) is the escalation for a thread that will not close by
argument. `@coderabbitai approve` (Step 9) is the last step, after every thread
is closed and CI is green. Both commands are *cheating surfaces* in the wrong
order; the Guardrails blocklist names every shape.

## The command surface — documented, not reinvented

| Scope | Command | Effect |
|---|---|---|
| a single thread | `@coderabbitai resolve` **as a reply inside the thread** | resolves **that** thread only |
| the whole PR | `@coderabbitai resolve` as a new top-level PR comment | resolves **all** active CodeRabbit threads |
| the whole PR | `@coderabbitai full review` | full re-review — the only re-review that works without delta reviews |
| the whole PR | `@coderabbitai approve` | the bot evaluates and approves if its conditions are met |
| the whole PR | `@coderabbitai pause` / `resume` / `ignore` / `configuration` / `help` | operational commands, out of scope here |

Three instruments, one order. The **reply** (Step 4) is what moves a thread and
what entitles the other two. **Resolve** (Step 8) is the escalation for a thread
that will not close by argument. **Approve** (Step 9) is the last step, after
every thread is closed and CI is green.

## Preventing Findings — the rules that actually reduce the count

Seven review rounds produced **99 findings** on one PR. Measured afterwards, the
findings were not evenly spread: **45 in one file**, **35 about tests**, and
**34 new findings in the last pass alone** — because that pass reviewed a head
that had grown by a 12k-line refactor. That is a process signature, not an
unlucky PR. Six rules attack the causes; the mechanics below are the traps that
cost the most time.

### 1. The symmetry rule — count the paths, migrate ALL of them

**A typed invariant applied to 2 of 3 call paths is not an invariant; it is the
next finding.** That PR introduced `AiConfigAccount` (which provider ACCOUNT a
ZDR statement describes) and checked the page-image slot, but not the extraction
slot. The next review pass produced a Major for exactly the missing path.

Before committing: list every path the rule must apply to (slot × create / edit /
recheck), **count** them, migrate them in the SAME commit, and pin the COUNT in a
test. If the count is not written down, the migration is not verifiable.

### 2. One push per review round — and per approval cycle

CodeRabbit reviews the **head diff**. Every push is a full new review and a new
batch of findings on the code just added: five pushes → five passes → 34 findings
in one hour.

Branch protection doubles the cost: `dismiss_stale_reviews: true` means every
push also **discards existing approvals**. A push is two costs, not one.

Finish locally (`format`, `analyze`, full suite), then push ONCE and answer ONCE.
Large diffs are fine; **growing** diffs are not.

### 3. Never refactor under open review

A refactor is a new diff under a reviewer that re-derives findings from it. If
the foundation is wrong, land the refactor on a clean base first (own PR, merged
fast), then rebase the feature. Feature + debt paydown inside one reviewed PR is
what turns one PR into eight rounds.

### 4. Tests as a matrix, never as examples

Table-driven state matrices are a fraction of the lines and cannot be carved into
31 separate threads. 2000 lines of hand-written example tests, written under
review pressure to close threads, produced 35 findings — the tests had the shape
of the thread, not of the domain.

A matrix row asserts an **invariant over the state space** ("no `zdrAttested:
true` leaves the device for an account nobody attested"), read from the fake
server's own request log — never from the implementation's opinion of itself.

### 5. Push first, then reply

Replying before pushing makes CodeRabbit review the old head; it then reports
"commit not found" and the thread cannot close for a reason that has nothing to do
with the code. Push, let the checks run, then reply.

### 6. `Fixed:` only when it is demonstrable

A reply that says "Fixed, but this part is untested" keeps the thread open by
construction — the reviewer is told the claim is incomplete. Choose exactly one:
`Fixed:` (with a commit and a named test) or `Deferred:` (with a tracked entry in
the change's `tasks.md`). Never both in one reply.

## Mechanics that cost the most time

* **`gh api -f body=@file` posts the PATH, not the file.** `-f` is a literal
  string; file content needs `-F body=@file`. Six empty replies were posted that
  way and had to be deleted afterwards.
* **CodeRabbit chat is rate limited** (25 messages/hour per repo owner, and a
  burst pauses chat for about a minute). Answering 37 threads within five minutes
  exhausted the budget and stopped the review; the PR then sat silent for ~40
  minutes with no explanation on our side.
* **Your reply does not resolve a thread — but you are not without an exit.**
  A thread is resolved by the reviewer (CodeRabbit) or a maintainer, never by the
  author's reply alone; that is exactly why the bot's thread-scoped `resolve`
  command exists (Step 8), and why an argued-but-open thread is *not* a dead end.
  Before treating open threads as a merge blocker, check the branch protection:
  on this repo `required_conversation_resolution` is `false`, so threads are
  bookkeeping — the real gate is `required_approving_review_count` plus
  `require_code_owner_reviews`. That gate is also why a stale
  `CHANGES_REQUESTED` review blocks even at `offen=0` (Step 9).
* **The bot's words are not the thread's state.** Its text said "Review thread
  resolved." while GraphQL reported `isResolved: false` for `r4869705188` — read
  `isResolved` (Step 4b), never the prose.
* **The GitHub UI can block a human, not the API.** In that same thread the owner
  could neither reply nor resolve through the frontend, while
  `gh api .../comments/{id}/replies -F body=@file` posted immediately. When the
  web control is missing, use the API — do not conclude the action is forbidden.
* **Do not claim a test cannot exist before debugging the harness.** A one-shot
  fallback looked "impossible to test end to end"; the actual cause was a provider
  the harness let auto-dispose. That wrong claim was argued on the record for a
  full round.

## Before You Push (checklist)

- [ ] Every path a new invariant must cover is migrated, and the count is pinned
      by a test (rule 1).
- [ ] `cargo fmt --check`, `cargo clippy` and the full test suite are green
      **before** the push, so the round needs one push, not three (rule 2).
- [ ] No refactor mixed into a feature PR (rule 3).
- [ ] New tests are matrix rows over invariants, not more examples (rule 4).
- [ ] The branch is pushed **before** any reply is posted (rule 5).
- [ ] Every reply is exactly one of `Fixed:` / `Deferred:` /
      `Not applicable:`, and `Fixed:` names a test (rule 6).
- [ ] ≤5 CodeRabbit messages this hour (rate limit).

## When to Use

- PR has CodeRabbitAI review comments
- Need to address reviewer feedback before merge
- Want to ensure all comments are properly responded to

## Prerequisites

- `gh` CLI installed and authenticated
- PR number or branch name

## Workflow

### Step 1: Read All Review Comments (primary + replies)

Fetch the **CodeRabbit primary comments** *and the full comment stream*: the
replies they carry are the next round's work, and a thread is only finished when
your status reply is its last message (Step 4/7). Keep the whole collection —
the coverage check needs parent/child relationships:

```bash
gh api repos/{owner}/{repo}/pulls/{pr}/comments --paginate --jq '
  .[] | select(.in_reply_to_id == null and .user.login == "coderabbitai[bot]")
  | {id: .id, path: .path, line: .line, body: .body[0:800]}'
```

- Only comments with `in_reply_to_id == null` and author
  `coderabbitai[bot]` are **primary comments** — each one needs your reply.
  Human comments and CodeRabbit replies are ignored for the thread gate.
- A comment is already handled when it has a child reply from you; skip
  replying twice.
- If CodeRabbit has already withdrawn a finding (its reply contains
  `<review_comment_withdrawn>` or "I withdraw"), still reply
  `Not applicable: withdrawn by reviewer` — never leave the thread silent.

### Step 2: Categorize Comments

For each comment, classify using exactly one of these three statuses:

- **Fixed**: Justified, will implement now
- **Deferred**: Valid but tracked in separate issue
- **Not applicable**: False positive or not relevant

### Step 3: Implement Fixes

For each "Fixed" comment:

1. Read the affected file
2. Understand the suggestion
3. Implement the fix
4. Verify with `cargo check`, `cargo test`, `cargo clippy`

### Step 4: Reply 1:1 to Every Comment (mandatory)

For EVERY CodeRabbit comment — `Fixed`, `Deferred`, or `Not applicable` —
post a **threaded** reply. Never replace these with a single summary comment.

```bash
gh api repos/{owner}/{repo}/pulls/{pr}/comments/{comment_id}/replies \
  -f body="Fixed: [what was changed]"

gh api repos/{owner}/{repo}/pulls/{pr}/comments/{comment_id}/replies \
  -f body="Not applicable: [reason]"
```

**Reply format** — the status word MUST be the first token of the reply:

- `Fixed: [what was changed]`
- `Deferred: [reason]. Tracked in issue #[number].`
- `Not applicable: [reason]`

After posting all replies, **verify thread coverage**. The gate is
**round-aware**: a thread is covered when **the last message in it is your
reply and it starts with the status vocabulary** — not when it merely contains
one status reply. An earlier `Fixed:` does not cover a later CodeRabbit
objection.

Why the change: a thread accumulates rounds (`your reply → CodeRabbit's
follow-up → your new reply`). Counting status replies would either block
correct loops ("duplicate") or, worse, pass a thread whose last word was
CodeRabbit's "I'm not marking the finding as addressed yet". Only the final
message decides whether the reviewer still has an open objection.

The check aggregates the full (paginated) comment stream first, so
parent/child relationships are evaluated against the whole collection, never
per-object:

```bash
gh api repos/{owner}/{repo}/pulls/{pr}/comments --paginate --jq '.[]' \
  | jq -s -r --arg me "$(gh api user --jq .login)" '
      . as $all
      | $all[]
      | select(.in_reply_to_id == null and .user.login == "coderabbitai[bot]") as $primary
      | [ $all[] | select(.in_reply_to_id == $primary.id) ] | sort_by(.created_at) as $thread
      | ($thread | last) as $last
      | if ($thread | length) == 0 then
          "NO_REPLY \($primary.id): \($primary.path)"
        elif ($last.user.login == "coderabbitai[bot]") then
          "CODERABBIT_REPLIED_LAST \($primary.id): \($primary.path) — read the follow-up and answer it"
        elif ($last.user.login != $me) then
          "NOT_MINE_LAST \($primary.id): \($primary.path) — last word by \($last.user.login)"
        elif ($last.body | test("^(Fixed|Deferred|Not applicable):") | not) then
          "MISSING_STATUS_WORD \($primary.id): \($primary.path) — your last reply must start with Fixed:/Deferred:/Not applicable:"
        else empty
        end'
```

The output must be empty.

- `NO_REPLY` — you never answered.
- `CODERABBIT_REPLIED_LAST` — **the normal state of an unfinished thread**.
  Read that reply: it either withdraws the finding (then answer
  `Not applicable: withdrawn by reviewer`) or restates it (then go back to
  Step 2/3 for that thread). Never leave CodeRabbit's objection as the last
  word.
- `MISSING_STATUS_WORD` — your reply exists but the reviewer's parser cannot
  see a status; the status word must be the **first token** (`Fixed: …`, not
  `Fixed (…)`, not "Thanks — fixed:").
- `NOT_MINE_LAST` — a human or bot answered after you; if it is a human,
  answer them as well (the status vocabulary is for CodeRabbit threads).

**Step 4b — the thread *state* check (GraphQL `isResolved`).** The reply check
above answers "who had the last word"; it cannot see whether a thread is
actually closed. Read that from GraphQL — never from the bot's prose, which can
say "Review thread resolved." while `isResolved` is still `false` (seen on
`r4869705188` in PR #1072, where a skill trusting the words reports success for
a blocked PR):

```bash
me="$(gh api user --jq .login)"
gh api graphql -F owner={owner} -F repo={repo} -F pr={pr} -f query='
  query($owner: String!, $repo: String!, $pr: Int!) {
    repository(owner: $owner, name: $repo) {
      pullRequest(number: $pr) {
        reviewThreads(first: 100) {
          totalCount
          nodes {
            id
            isResolved
            path
            comments(last: 1) { nodes { author { login } body } }
          }
        }
      }
    }
  }' | jq -r --arg me "$me" '
    .data.repository.pullRequest.reviewThreads as $t
    | "reviewThreads totalCount=\($t.totalCount) offen=\([$t.nodes[] | select(.isResolved | not)] | length)",
      ( $t.nodes[] as $n
        | ($n.comments.nodes[0]) as $last
        | if ($n.isResolved | not) then
            "OPEN \($n.id) \($n.path) — last word by \($last.author.login): \($last.body[0:100] | gsub("\n"; " "))"
          elif ($last.author.login == $me) then
            ( if ($last.body | test("^(Fixed|Deferred|Not applicable):"))
              then "RESOLVED \($n.id)"
              else "RESOLVED_WITHOUT_STATUS_LAST \($n.id) \($n.path) — resolved, but our last reply carried no status word"
              end )
          elif ($last.author.login == "coderabbitai[bot]") then
            "RESOLVED_WHILE_BOT_HAD_LAST_WORD \($n.id) \($n.path) — the objection was never answered"
          else
            "RESOLVED_BY_HUMAN \($n.id) \($n.path) — closed by \($last.author.login) (advisory: not our status reply)"
          end)'
```

- `RESOLVED_WITHOUT_STATUS_LAST` and `RESOLVED_WHILE_BOT_HAD_LAST_WORD` are the
  cheating shapes this gate exists to catch: a thread closed while its last
  message was **not** our status-prefixed reply — a resolve that skipped the
  argument. Reopen it by arguing it properly (Step 4), and only then escalate
  (Step 8).
- `RESOLVED_BY_HUMAN` is **advisory**, not a failure: a maintainer closed a
  thread themselves (seen on PR #1072). Record it in the summary; there is no
  need to reopen a thread a human closed.
- `offen=0` is the precondition that Step 8's blanket form and Step 9 both
  require; a non-zero count means another reply round (Step 4) or a
  thread-scoped resolve (Step 8) — never an approval.
- `reviewThreads(first: 100)` pages at 100; add
  `pageInfo { hasNextPage endCursor }` on a PR that exceeds it.

Do not delete or silently rewrite history to satisfy the gate: replying again
with the current status **is** the intended mechanism, and later rounds may
legitimately flip a status (a thread that was `Deferred` can end `Fixed` once
the deferred half is delivered — say so explicitly in the new reply instead of
editing the old one).

### Step 5: Commit and Push

```bash
# Stage ALL files modified for this review (source, tests, docs, skills, etc.)
git add backend/crates/{crate}/src/{file}.rs
git add backend/crates/{crate}/tests/{file}.rs
git add backend/crates/{crate}/Cargo.toml
git add backend/.pi/skills/{skill}/SKILL.md

# Inspect what will be committed
git diff --cached

# Commit with conventional message
git commit -m "fix: address CodeRabbitAI review feedback

- [List of fixes]

Co-authored-by: [model] ([provider])"

# Push
git push
```

### Step 6: Verify Coverage, Then Request Re-review

1. Re-run the Step 4 coverage check **and** the Step 4b state check: no
   `NO_REPLY` / `CODERABBIT_REPLIED_LAST` / `MISSING_STATUS_WORD` /
   `NOT_MINE_LAST` line, no `RESOLVED_WITHOUT_STATUS_LAST` and no
   `RESOLVED_WHILE_BOT_HAD_LAST_WORD` line. `offen` may still be non-zero here —
   the bot resolves its own threads on the next pass — but a thread closed
   without a status reply as its last message is not.
2. Only then post the top-level re-review request (additive, after all
   replies exist):

```bash
gh pr comment {pr} --body "@coderabbitai I replied to every comment thread (Fixed/Deferred/Not applicable). Could you please re-review?"
```

If any thread still fails the coverage check, return to Step 4 — do **not**
request re-review.

### Step 7: Poll for the next round (this is where most PRs stall)

A re-review request is a *request*, not a result. CodeRabbit answers each
reply and may file additional findings (sometimes on the fix itself), and the
PR stays `CHANGES_REQUESTED` until its **last submitted review** flips. So the
job ends only when both are true:

```bash
# (a) no thread ends on a CodeRabbit message — run the Step 4 check again
# (b) the newest review by the bot is not CHANGES_REQUESTED
gh api repos/{owner}/{repo}/pulls/{pr}/reviews \
  --jq '[.[] | select(.user.login == "coderabbitai[bot]")] | last | {state, submitted_at}'
```

An acknowledgement that is **not** a review ("I've noted the fixes … I have
not independently verified them") does not clear (b) — the stale
`CHANGES_REQUESTED` review is still the blocking review.

Three legitimate exits, in escalation order, each with its precondition:

| Exit | Command | Precondition |
|---|---|---|
| full re-review | `@coderabbitai full review` (top-level comment) | every thread ends on our status reply (Step 4). The delta form `@coderabbitai review` re-reads only the new commits and, on a plan without delta reviews, produces no review at all |
| bot approval | `@coderabbitai approve` (Step 9) | `reviewThreads` reports `offen=0` **and** CI is green with nothing pending **and** the standing review predates the last fix commit |
| owner dismissal | `PUT .../reviews/{id}/dismissals` | owner-only, last resort, and **never silent** — the PR comment names the stale review and the commits that answered it |

`dismiss_stale_reviews: true` is the reason a push costs an approval: it discards
every existing approval on the branch, so "approved → one more push" ends
`BLOCKED` again with no new objection attached. It is also why `approve` waits
for the head to settle (Step 9, precondition 3).

Say explicitly in the PR that the review is stale, which commits answered it,
and why the remaining checks are green — never dismiss silently. Resolving every
thread does **not** unblock the PR while a `CHANGES_REQUESTED` review stands:
that is what Step 9 is for.

Re-poll on a timer while the CI run finishes; a review submitted *before* your
last push reviews the old code and will look unsatisfied for that reason alone.

```bash
# Poll: repeat until no thread ends on CodeRabbit and the last review is not
# CHANGES_REQUESTED. Cite the commit each round answered.
```

Only then post the final summary and hand the PR back.

### Step 8: Close a thread that will not close by argument (`resolve`)

A thread the bot keeps re-raising after a correct reply is the only state in
which a resolve is legitimate — and the reply is what establishes the
entitlement. `@coderabbitai resolve` posted **as a reply inside the thread**
closes exactly that thread. The same text as a top-level PR comment closes
**every** active CodeRabbit thread at once, and is therefore reserved for "all
threads are genuinely closed".

All four preconditions hold before the command is posted:

1. the thread already ends with a status-prefixed reply from us (Step 4/4b);
2. the finding is `Deferred:` **with a tracked issue** or `Not applicable:`
   **with a reason the bot already read**, and the bot keeps re-raising it — a
   valid in-scope finding is fixed, never resolved away;
3. the reply names the commit and, for `Deferred:`, the issue number;
4. it is posted **in that thread**, never as a blanket PR comment.

The command rides as a reply: status word first (so the Step 4 gate still
recognises it), `@coderabbitai resolve` last.

```bash
cat >/tmp/cr-resolve.md <<'EOF'
Deferred: [reason]. Tracked in issue #1083. Answered in COMMIT_SHA.

@coderabbitai resolve
EOF

gh api repos/{owner}/{repo}/pulls/{pr}/comments/{comment_id}/replies \
  -F body=@/tmp/cr-resolve.md
```

`-F`, never `-f`: `-f body=@file` posts the literal path.

**One reply, not two.** Posting `@coderabbitai resolve` as its own second reply
(the shape PR #1072 actually used) leaves the thread's last message without a
status word, and the Step 4b gate flags exactly that as
`RESOLVED_WITHOUT_STATUS_LAST`. Status word first, command last, in the same
reply body.

**This path works when the web UI refuses.** In PR #1072 the owner could
neither reply nor resolve in thread `r4869705188` through the frontend; the API
call above posted immediately and the thread flipped to `isResolved: true`
within 90 s. A UI that declines to render the control is not a permission
decision.

The blanket form, only after the Step 4b state check reports `offen=0`:

```bash
gh pr comment {pr} --body "@coderabbitai resolve

Every review thread is closed; the per-thread status replies are in the threads."
```

Resolving threads is bookkeeping, not approval: it does not unblock the PR while
a `CHANGES_REQUESTED` review stands (Step 9).

### Step 9: Unblock the PR (`approve`) — the last step, never the first

Closing every thread leaves the PR `BLOCKED` whenever the bot's last *review* is
`CHANGES_REQUESTED`. `@coderabbitai approve` is the bot's own exit from that
state, and the only exit that needs no human.

All three preconditions hold:

1. **every thread is resolved** — the Step 4b state check prints `offen=0`;
2. **CI is green and nothing is pending** — a red or pending check is a hard no;
3. **the review being replaced is provably stale** — its `submitted_at` is
   earlier than the last fix commit, and the accompanying PR comment names the
   commits that answered it.

```bash
gh pr view {pr} --json commits --jq '.commits[-1].committedDate'
gh api repos/{owner}/{repo}/pulls/{pr}/reviews \
  --jq '[.[] | select(.user.login == "coderabbitai[bot]")] | last | {id, state, submitted_at}'
gh pr checks {pr}

gh pr comment {pr} --body "@coderabbitai approve

Every review thread is resolved (reviewThreads: 0 open). CI is green as of
COMMIT_SHA. The standing CHANGES_REQUESTED review was submitted BEFORE the seven
fix commits abc1234..def5678, so it cannot have seen them."
```

Do **not** fire it in the same round as your last push: the bot reviews the head
diff, so an approval requested before the head settles is a claim about code the
bot has not read.

## Worked example — PR #1072's shape (16 threads, one `Deferred:`)

A dry run over the PR this hierarchy was measured on: 16 CodeRabbit threads,
three reply rounds.

| Thread | Rounds | Where it ended | What closes it |
|---|---|---|---|
| 15 threads | `Fixed:` in rounds 1–3, each naming the commit and the test | our status reply | **nothing further** — the reply already closed the argument |
| 1 thread (`r4869705188`) | `Fixed:` → bot re-raised → `Deferred: … Tracked in #1083` | our `Deferred:` reply, bot re-raised twice more | **Step 8, thread-scoped** — `Deferred:` + `@coderabbitai resolve` inside that thread only |

Where each command fires:

1. **Rounds 1–3 — replies only** (Step 4). No `resolve`, no `approve`: the
   threads still carry open objections, so both would be blocklist shapes.
2. **After round 3 — state check** (Step 4b): `reviewThreads totalCount=16
   offen=1`, although the bot's own text in that thread said "Review thread
   resolved." That contradiction is why the count comes from GraphQL.
3. **Step 8 on that one thread:** a `Deferred:` reply naming `#1083` and the
   commit, with `@coderabbitai resolve` posted inside it → `offen=0` within
   90 s. The other 15 threads stay untouched because the command is
   thread-scoped; the blanket form would have been the wrong instrument. PR
   #1072 posted the command as its **own** second reply, which left that
   thread's last message without a status word — the Step 4b gate flags that as
   `RESOLVED_WITHOUT_STATUS_LAST`, and the single-reply form above is what keeps
   reply and resolve in one message.
4. **Still blocked:** the PR reads `BLOCKED review=CHANGES_REQUESTED`, because
   that review was submitted before the seven fix commits and the bot's later
   reviews were all `COMMENTED` — resolving threads never clears it.
5. **Step 9:** `@coderabbitai approve` once CI is green, naming
   `abc1234..def5678` as the commits the stale review never saw. The delta form
   (`@coderabbitai review`) produced no review at all on this plan (no delta
   reviews); only a full re-review, an owner dismissal, or this approval replaces
   the decision.

The `Deferred:` thread is the reason the hierarchy exists: it could not be
closed by argument, it could not be fixed in scope, and it must not be resolved
without the reply that names the issue.

## Comment Response Templates

### Fixed

```
Fixed: [Brief description of what was changed].

[Optional: Reference to commit or file changes]
```

### Deferred

```
Deferred: [Reason for deferring].

Tracked in issue #[number]. [Brief explanation of why it's a separate concern].
```

### Not Applicable

```
Not applicable: [Reason why this doesn't apply].

[Explanation of current behavior or why the suggestion isn't relevant]
```

## Common CodeRabbitAI Patterns

| Pattern | Typical Response |
|---------|------------------|
| "Document X" | Fixed |
| "Add test for Y" | Deferred (if complex) |
| "Use ErrorKind::NotFound" | Fixed (if justified) |
| "Merge duplicate headers" | Fixed |
| "Do not echo secrets" | Fixed (security) |
| "Add reconciliation" | Deferred (cleanup worker) |
| Already withdrawn by CodeRabbit | Not applicable (withdrawn by reviewer) |
| "I'm not marking the finding as addressed yet" + a new objection | Fixed (it is a new finding — fix it, then reply again) |
| "the fix introduces/reveals …" | Fixed (the fix itself is the finding; verify the claim first) |
| Follow-up asks for a test of the exact sequence | Fixed (add it; a unit test through a fake is not the sequence) |
| "I recommend …" (advisory, not the finding) | Fixed or Not applicable — state which and why, never leave it unanswered |

## Guardrails

- **1:1 threaded replies are mandatory** — never substitute a single
  summary comment for per-comment replies; a summary alone does not resolve
  CodeRabbit threads
- **Read CodeRabbit's replies to your replies** — the bot's follow-up is a
  finding, not a receipt. A thread you consider "answered" but which ends on
  "I'm not marking the finding as addressed yet" is open work
- **The gate is the last message, not a count** — one `Fixed:` does not cover a
  later objection; answer each round with a fresh status reply
- **The hierarchy is reply > resolve > approve** — the reply is never replaced;
  `resolve` (Step 8) only for a thread that will not close by argument, in that
  thread, with all four preconditions; `approve` (Step 9) only after
  `offen=0`, green CI, and a provably stale review
- **Read the state, not the words** — `isResolved` / `reviewThreads` from
  GraphQL (Step 4b), never the bot's "Review thread resolved." prose
- **Never use either command to skip work.** The blocklist:
  - resolving a thread before the status-prefixed reply exists;
  - resolving a thread whose last message is an **unanswered objection**;
  - resolving a valid **in-scope** finding instead of fixing it;
  - `Deferred:` without a tracked issue;
  - `approve` while any check is red or pending;
  - `approve` in the same round as the last push;
  - a **silent** dismissal of a stale review (Step 7 — name the commits, always);
  - `@coderabbitai resolve` at PR level while a single thread still carries an
    open objection
- **A stale `CHANGES_REQUESTED` review is not a resolved review** — check the
  bot's newest review state, not only the thread coverage
- **Use consistent status vocabulary** as the first token of every reply:
  Fixed, Deferred, or Not applicable
- **Reply to EVERY comment** — including withdrawn ones — before requesting
  re-review
- **Verify thread coverage** (no `NO_REPLY` / `CODERABBIT_REPLIED_LAST` /
  `MISSING_STATUS_WORD` / `NOT_MINE_LAST` line from Step 4, no
  `RESOLVED_WITHOUT_STATUS_LAST` line from Step 4b) before posting the re-review
  request
- **Stage only intended files** — do not use `git add -A`
- **Verify fixes compile** before committing
- **Use conventional commit messages**
