---
name: git-workflow
description: How work enters pacolang/paco. Issue first, a branch named after the issue, Conventional Commits, a PR that closes the issue. Use before creating a branch, writing an issue, committing, or opening a pull request in this repository.
---

# Git workflow

No change starts without an issue. No branch exists without an issue number.

## 1. Issue

1. Look for one that already covers the work: `gh issue list --repo pacolang/paco --search "<words>"`.
2. If there is none, create it: `gh issue create --repo pacolang/paco --title "..." --body-file <file>`.
3. A compiler bug uses `.github/ISSUE_TEMPLATE/bug_report.yml`. A design question is not an issue: it goes to `context.md`.

The issue is the maintainer proposing the change, in the first person. It is not a report about the project written from the outside, and it never says who or what drafted it.

- English.
- Title: the gap or the problem, stated plainly. `Runtime has no way to end the process with a caller-chosen exit status`. No type prefix, no emoji.
- Body: what is wrong or missing, a minimal example when one helps, why it matters, what I'm going to do. Short paragraphs. Bullets only for things that are a real list.
- Every number is measured, never estimated.
- No headings (`## Summary`, `## Motivation`, `## Acceptance criteria`), no filler ("this issue aims to", "comprehensive", "robust", "seamless", "leverage"), no closing recap, no AI footer.

Right:

> I want CI to stop letting four things through: ...

Wrong:

> ## Summary
> This issue proposes a comprehensive overhaul of the project's quality tooling to ensure robust code quality.

## 2. Branch

`<type>/<issue>`: the kind of work and the issue number, nothing else. Cut it from an up-to-date `main`:

```
git fetch origin
git switch -c feature/128 origin/main
```

- `<type>`: `feature` for new behaviour, tooling or docs; `bugfix` for a fix; `test` for tests only.
- `<issue>`: the issue number.

No description after the number: the issue already says what the work is. One branch per issue. Unrelated work found on the way gets its own issue and its own branch.

Never `feature/128-ci-quality-gates`, `chore/quality-gates`, `fix-stuff`, `claude/...`, or a branch without a number.

Get the name right before pushing. Renaming a branch that has an open pull request closes the PR, and a PR's head branch can't be changed.

## 3. Commits

[Conventional Commits](https://www.conventionalcommits.org/): `<type>(<scope>): <summary>`.

- Types: `feat`, `fix`, `test`, `docs`, `refactor`, `perf`, `style`, `build`, `ci`, `chore`.
- Scope: the part touched, as the history uses it: `syntax`, `types`, `borrow`, `mir`, `driver`, `runtime`, `stdlib`, `link`, `conformance`, `spec`, `ci`, `deps`. Leave it out when the change spans the repository.
- Summary: imperative, lowercase, no final period, at most about 72 characters. `feat(runtime): suspend a task on a raw file descriptor's readiness`.
- Body only for the why the diff can't show. Footer: `Refs #<issue>`.
- One logical change per commit. Mechanical changes (formatting, renames, lockfile bumps) get a commit of their own, so review and `git blame` stay readable.
- Breaking change: `!` after the type or scope, plus a `BREAKING CHANGE:` footer.

## 4. Pull request

- Title: the subject of the main commit.
- Body: `.github/pull_request_template.md`, with `Closes #<issue>` when the PR finishes the issue and `Refs #<issue>` when it is one step of several.
