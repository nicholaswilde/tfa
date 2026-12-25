---
name: release-summary
description: Generates clean GitHub release summary based on git logs using scripts/release_summary.py. Trigger: /release-summary, "release summary", "generate release notes".
---

# /release-summary [range]

Generates a clean, professional GitHub release summary based on git logs.

## Description

This skill uses `scripts/release_summary.py` to read git commit subjects and bodies, extract PR and issue references, format them into a structured markdown summary (Features, Bug Fixes, etc.), and update the existing GitHub release in-place.

## Protocol

1. Execute the Python script. If no range is provided, it automatically detects the latest two tags.

   ```bash
   rtk uv run scripts/release_summary.py [range]
   # or
   task release:summary
   ```

   Pass `--dry-run` to preview the generated markdown without updating GitHub.

2. **PR & Issue References**: `scripts/release_summary.py` extracts deduplicated `#N` references from commit subjects, commit bodies, and merge/other commits (`#123`, `Fixes #123`, `Closes #123`, `Resolves #123`, `(#123)`, and GitHub `/issues/N` or `/pull/N` URLs).
   - References belonging to categorized commits (`feat`, `fix`, `refactor`, `perf`, `style`, `docs`) are appended inline to each bullet (merging with any trailing `(#N)` list instead of duplicating).
   - Remaining references from merge commits or uncategorized commits (`test`, `ci`, `chore`, etc.) are listed under `**Related Issues & PRs**` above `**Full Changelog**`.

3. **Special Thanks**: If the user asks to add special thanks (e.g. to a contributor or tester), pass `--thanks` (and optionally `--for` / reason):

   ```bash
   # Name and reason
   rtk uv run scripts/release_summary.py [range] --thanks "<Name>" --for "<reason>"

   # Or full message
   rtk uv run scripts/release_summary.py [range] --thanks "Huge thanks to **<Name>** for <reason>!"
   ```

   This generates the section:

   ```markdown
   ### 🙏 **Special Thanks**

   Huge thanks to **<Name>** for <reason>!
   ```

4. The script runs `gh release edit` to update the existing release in-place without forcing `--draft`. Pass `--draft` or `--prerelease` explicitly to change release status (if the release does not exist yet, it falls back to `gh release create --draft`).
