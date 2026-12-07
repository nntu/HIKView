---
trigger: always_on
description: "Mandatory daily changelog archive rule: every new feature, fix, or release update must record an entry in changelog/<YYYY-MM-DD>.md."
---

# Daily Changelog Archive Rule (MUST)

1. **Location & Naming**:
   - Store all changelogs under `changelog/<YYYY-MM-DD>.md` (local date, e.g. `changelog/2026-12-07.md`).
   - If `changelog/<YYYY-MM-DD>.md` already exists for the current date, **append** a new timestamped or milestone section rather than overwriting earlier entries from the same day.
2. **Required Content per Update**:
   - **Summary / Milestone** (and commit hash / build version if applicable).
   - **Added / Changed / Fixed** bullet list with affected module or file paths.
   - **Verification**: actual build/test commands run and their observed results (never fabricate unrun checks).
3. **Security**:
   - Never include passwords, keys, tokens, or credential-bearing URLs in changelog files.
