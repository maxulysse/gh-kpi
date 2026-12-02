<p align="center"><img src="assets/logo.svg" alt="gh-kpi" width="160"></p>

# gh-kpi

Report the GitHub activity of one or more users over a period, grouped by project, as a Markdown report (and optional JSON).

Counts per repository and user: commits, PRs opened, PRs merged, reviews, issues opened, comments, releases. Lists the releases the users contributed to.

## Usage

Needs an authenticated [GitHub CLI](https://cli.github.com) (`gh auth login`).

```bash
cargo install --path .
gh-kpi --from 2026-10-01 --to 2026-10-31                        # gh user, everything
gh-kpi --from 2026-10-01 --to 2026-12-31 -u maxulysse -u ewels \
  --include nf-core --exclude 'nf-core/website' -o report.md --json report.json
gh-kpi --from 2026-01-01 --to 2026-12-31 -c gh-kpi.toml
```

Patterns: a bare name (`nf-core`) matches every repo of that org or user, anything with a `/` is a glob on `owner/repo` (`nf-core/download*cache`). Matching ignores case.

## Config

See [`gh-kpi.example.toml`](gh-kpi.example.toml): `users`, `include`, `exclude` and `[[project]]` tables mapping repo patterns to a project name. First matching project wins, unmatched repos are grouped by owner. CLI flags replace the config lists.

## Sources

- Commits, PRs opened, reviews, issues: the user's contribution graph (`contributionsCollection`), as on their profile. Commits count on default branches of non-fork repos only.
- PRs merged: search `is:pr is:merged author:<user> merged:<from>..<to>`, so it includes PRs opened before the period.
- Comments: issue and PR conversation comments (`issueComments`). Review comments are part of reviews.
- Releases: published in the period, in repos with activity in the period or the year before. A user is credited when they authored a commit in the release, or authored or reviewed one of its PRs. The release is compared with the newest older release it descends from (skipping other release lines), or else the newest one it shares history with. The commits of the PRs in that range count too, so a squash-merged `dev -> main` release PR still credits the PRs merged into `dev`. A repo's first release credits every review of a PR merged before it, even into branches it does not contain. Project totals count each release once. Releases that cannot be checked are counted in an **Incomplete** line at the top of the report.

Days are UTC. Private repositories count only when the `gh` token can see them.

## License

MIT, see [`LICENSE`](LICENSE).
