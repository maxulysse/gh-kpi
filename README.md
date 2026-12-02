<h1><img src="assets/logo.svg" alt="gh-recap" width="160"></h1>

[![CI](https://github.com/maxulysse/gh-recap/actions/workflows/ci.yml/badge.svg)](https://github.com/maxulysse/gh-recap/actions/workflows/ci.yml)

Report the GitHub activity of one or more users over a period, grouped by project, as a Markdown report (and optional JSON).

Counts per repository and user: commits, PRs opened, PRs merged, reviews, issues opened, comments, releases. Lists the releases the users contributed to.

> When a measure becomes a target, it ceases to be a good measure. ([Goodhart's law](https://en.wikipedia.org/wiki/Goodhart%27s_law))

These counts show where work happened, not its value: use them to start a conversation, not to rank or set targets for people.

## Install

Needs [Rust](https://rustup.rs) 1.85 or later and an authenticated [GitHub CLI](https://cli.github.com) (`gh auth login`): every API call goes through `gh`.

```bash
cargo install --git https://github.com/maxulysse/gh-recap
```

## Usage

```bash
gh-recap --from 2026-10-01 --to 2026-10-31                        # gh user, everything
gh-recap --from 2026-10-01 --to 2026-12-31 -u maxulysse -u ewels \
  --include nf-core --exclude 'nf-core/website' -o report.md --json report.json
gh-recap --from 2026-01-01 --to 2026-12-31 -c gh-recap.toml
```

| Option           | Description                                                                        |
| ---------------- | ---------------------------------------------------------------------------------- |
| `--from`, `--to` | First and last day of the period, both included (`YYYY-MM-DD`, UTC)                |
| `-u`, `--user`   | GitHub login to report on, repeatable. Default: config `users`, else the `gh` user |
| `--include`      | Only count these repos, repeatable                                                 |
| `--exclude`      | Skip these repos, repeatable                                                       |
| `-c`, `--config` | TOML config, see [Config](#config)                                                 |
| `-o`, `--output` | Write the Markdown report here instead of stdout                                   |
| `--json`         | Also write the counts and releases as JSON                                         |

Patterns: a bare name (`nf-core`) matches every repo of that org or user, anything with a `/` is a glob on `owner/repo` (`nf-core/download*cache`). Matching ignores case.

Progress and warnings go to stderr.

## Output

The Markdown report has totals by project (repos outside the config projects are grouped under their owner, org or user), by user (with several users), the releases the users contributed to, and per-repository details:

```markdown
## By project

| Project   | Commits | PRs opened | PRs merged | Reviews | Issues | Comments | Releases |
| --------- | ------: | ---------: | ---------: | ------: | -----: | -------: | -------: |
| nf-core   |      16 |          9 |          7 |      56 |      0 |        6 |        3 |
| **Total** |      16 |          9 |          7 |      56 |      0 |        6 |        3 |

## Releases

| Project | Repository    | Release                                                        | Published  | Users      |
| ------- | ------------- | -------------------------------------------------------------- | ---------- | ---------- |
| nf-core | nf-core/sarek | [3.12.0](https://github.com/nf-core/sarek/releases/tag/3.12.0) | 2026-11-11 | @maxulysse |
```

The JSON has `counts`, one object per project, repo and user with one field per metric (`commits`, `prs_opened`, `prs_merged`, `reviews`, `issues`, `comments`, `releases`), and `releases`, one object per release with `project`, `repo`, `tag`, `url`, `published` and `users`.

## Config

See [`gh-recap.example.toml`](gh-recap.example.toml): `users`, `include`, `exclude` and `[[project]]` tables mapping repo patterns to a project name. First matching project wins, unmatched repos are grouped by owner. CLI flags replace the config lists.

## Sources

- Commits, PRs opened, reviews, issues: the user's contribution graph (`contributionsCollection`), as on their profile. Commits count on default branches of non-fork repos only.
- PRs merged: search `is:pr is:merged author:<user> merged:<from>..<to>`, so it includes PRs opened before the period.
- Comments: issue and PR conversation comments (`issueComments`). Review comments are part of reviews.
- Releases: published in the period, in repos with activity in the period or the year before. A user is credited when they authored a commit in the release, or authored or reviewed one of its PRs. The release is compared with the newest older release it descends from (skipping other release lines), or else the newest one it shares history with. The commits of the PRs in that range count too, so a squash-merged `dev -> main` release PR still credits the PRs merged into `dev`. A repo's first release credits every review of a PR merged before it, even into branches it does not contain. Project totals count each release once. Releases that cannot be checked are counted in an **Incomplete** line at the top of the report.

Days are UTC. Private repositories count only when the `gh` token can see them.

## Limits

- Contribution graph counts cover at most 100 repositories per metric and year.
- Only a repo's 100 newest releases are read.
- Release credit reads the first 100 reviews and last 250 commits of each PR.

## Development

```bash
prek install          # run the hooks on every commit
prek run --all-files  # rustfmt, clippy, prettier and file checks
cargo test
```

## License

MIT, see [`LICENSE`](LICENSE).
