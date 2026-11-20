# gh-activity

Report the GitHub activity of one or more users over a period, grouped by project, as a Markdown report (and optional JSON).

Counts per repository and user: commits, PRs opened, PRs merged, reviews, issues opened, comments.

## Usage

Needs an authenticated [GitHub CLI](https://cli.github.com) (`gh auth login`).

```bash
cargo install --path .
gh-activity --from 2026-10-01 --to 2026-10-31                        # gh user, everything
gh-activity --from 2026-10-01 --to 2026-12-31 -u maxulysse -u ewels \
  --include nf-core --exclude 'nf-core/website' -o report.md --json report.json
gh-activity --from 2026-01-01 --to 2026-12-31 -c gh-activity.toml
```

Patterns: a bare name (`nf-core`) matches every repo of that org or user, anything with a `/` is a glob on `owner/repo` (`nf-core/download*cache`). Matching ignores case.

## Config

See [`gh-activity.example.toml`](gh-activity.example.toml): `users`, `include`, `exclude` and `[[project]]` tables mapping repo patterns to a project name. First matching project wins, unmatched repos are grouped by owner. CLI flags replace the config lists.

## Sources

- Commits, PRs opened, reviews, issues: the user's contribution graph (`contributionsCollection`), as on their profile. Commits count on default branches of non-fork repos only.
- PRs merged: search `is:pr is:merged author:<user> merged:<from>..<to>`, so it includes PRs opened before the period.
- Comments: issue and PR conversation comments (`issueComments`). Review comments are part of reviews.

Days are UTC. Private repositories count only when the `gh` token can see them.
