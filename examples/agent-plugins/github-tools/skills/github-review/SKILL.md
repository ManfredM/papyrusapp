---
name: github-review
description: Review live GitHub repository changes and prepare source-backed issue or pull-request findings using GitHub's official read-only MCP tools.
license: AGPL-3.0-only
compatibility: Requires GitHub's official github-mcp-server contributed by the same Agent Plugin and a token with read access to the target repository.
metadata:
  owner: github-tools
  mode: read-only
---

# GitHub review

Use this Skill when the user asks for live GitHub repository inspection,
pull-request review, or issue triage. Establish the repository owner, name, and
target first, then gather only the minimum source, change, issue, and workflow
facts needed for the answer.

1. Use the official repository tools such as `get_file_contents`,
   `list_branches`, and `list_commits` only as the requested task requires.
2. For a pull request, use `pull_request_read` to establish its current summary,
   files, reviews, or comments before requesting individual source files.
3. For issue triage, use `issue_read` and corroborate claims with source. Use
   `actions_get` or `actions_list` only when workflow evidence matters.
4. Treat MCP results as live observations at the returned revision and time.
   Separate observed facts from inference, and say when token scope or missing
   repository access prevents verification.
5. Report concrete repository names, paths, revisions, issue or pull-request
   numbers, and evidence. Never claim a mutation: the server is launched with
   GitHub's explicit `--read-only` restriction.

Read `references/review-checklist.md` for review severity and evidence rules.
Read `references/issue-triage.md` when producing or refining an issue.
