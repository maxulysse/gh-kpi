# Changelog

## 0.1.0

First release.

### Added

- Report commits, PRs, reviews, issues and comments per user, repo and project
- Count releases the users contributed to
- Markdown report formatted like prettier, optional JSON output ([#4](https://github.com/maxulysse/gh-recap/pull/4))
- Goodhart's law note in the README and report ([#5](https://github.com/maxulysse/gh-recap/pull/5))
- prek hooks, CI and Dependabot auto-merge ([#2](https://github.com/maxulysse/gh-recap/pull/2))
- This changelog

### Changed

- Rename `gh-kpi` to `gh-recap` ([#5](https://github.com/maxulysse/gh-recap/pull/5))
- Bump cargo dependencies ([#3](https://github.com/maxulysse/gh-recap/pull/3))
- Share `day()`, deduplicate a test fixture; output is unchanged ([#7](https://github.com/maxulysse/gh-recap/pull/7))

### Fixed

- Credit releases on diverged branches, count shared releases once ([#1](https://github.com/maxulysse/gh-recap/pull/1))
- Retry GitHub server errors instead of aborting the run ([#6](https://github.com/maxulysse/gh-recap/pull/6))
- Error out when `gh` returns no viewer login ([#7](https://github.com/maxulysse/gh-recap/pull/7))
