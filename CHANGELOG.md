# gh-recap: Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/)
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0](https://github.com/maxulysse/gh-recap/releases/tag/0.1.0)

First release.

### Added

- Report commits, PRs, reviews, issues and comments per user, repo and project
- Count releases the users contributed to
- [#2](https://github.com/maxulysse/gh-recap/pull/2) - Add prek hooks, CI and Dependabot auto-merge
- [#4](https://github.com/maxulysse/gh-recap/pull/4) - Format the Markdown report like prettier, add optional JSON output
- [#5](https://github.com/maxulysse/gh-recap/pull/5) - Add a Goodhart's law note to the README and report
- [#8](https://github.com/maxulysse/gh-recap/pull/8) - Add this changelog

### Changed

- [#3](https://github.com/maxulysse/gh-recap/pull/3) - Bump cargo dependencies
- [#5](https://github.com/maxulysse/gh-recap/pull/5) - Rename `gh-kpi` to `gh-recap`
- [#7](https://github.com/maxulysse/gh-recap/pull/7) - Share `day()`, deduplicate a test fixture; output is unchanged

### Fixed

- [#1](https://github.com/maxulysse/gh-recap/pull/1) - Credit releases on diverged branches, count shared releases once
- [#6](https://github.com/maxulysse/gh-recap/pull/6) - Retry GitHub server errors instead of aborting the run
- [#7](https://github.com/maxulysse/gh-recap/pull/7) - Error out when `gh` returns no viewer login
