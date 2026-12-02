mod github;

use chrono::{Days, NaiveDate};
use clap::Parser;
use github::METRICS;
use glob::Pattern;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

/// Report GitHub activity (commits, PRs, reviews, issues, comments, releases) of users over a period,
/// grouped by project.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// First day of the period (YYYY-MM-DD, UTC)
    #[arg(long)]
    from: NaiveDate,
    /// Last day of the period, included (YYYY-MM-DD, UTC)
    #[arg(long)]
    to: NaiveDate,
    /// TOML config with users, include, exclude and projects
    #[arg(long, short)]
    config: Option<PathBuf>,
    /// GitHub login to report on, repeatable [default: config users, else the gh user]
    #[arg(long = "user", short)]
    users: Vec<String>,
    /// Only count these orgs/users or owner/repo globs, repeatable (replaces config include)
    #[arg(long)]
    include: Vec<String>,
    /// Skip these orgs/users or owner/repo globs, repeatable (replaces config exclude)
    #[arg(long)]
    exclude: Vec<String>,
    /// Write the Markdown report here instead of stdout
    #[arg(long, short)]
    output: Option<PathBuf>,
    /// Also write the per user and repository counts as JSON
    #[arg(long)]
    json: Option<PathBuf>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Config {
    users: Vec<String>,
    include: Vec<String>,
    exclude: Vec<String>,
    #[serde(rename = "project")]
    projects: Vec<Project>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Project {
    name: String,
    repos: Vec<String>,
}

/// Repository patterns: a bare name matches every repo of that owner, otherwise a glob on `owner/repo`.
struct Patterns(Vec<Pattern>);

impl Patterns {
    fn new(patterns: &[String]) -> Result<Self, String> {
        patterns
            .iter()
            .map(|p| {
                let p = p.to_lowercase();
                let glob = if p.contains('/') { p } else { format!("{p}/*") };
                Pattern::new(&glob).map_err(|e| format!("bad pattern '{glob}': {e}"))
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    fn matches(&self, repo: &str) -> bool {
        let repo = repo.to_lowercase();
        self.0.iter().any(|p| p.matches(&repo))
    }
}

type Counts = [u64; METRICS.len()];

/// A release that at least one of the users contributed to.
struct ReleaseRow {
    project: String,
    repo: String,
    release: github::Release,
    users: BTreeSet<String>,
}

/// (project, repo, user).
type Key = (String, String, String);

/// Activity counts per key. Releases are counted from `ReleaseRow`s instead, since users share them.
type Table = BTreeMap<Key, Counts>;

fn main() -> ExitCode {
    match run(Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Args) -> Result<(), String> {
    if args.from > args.to {
        return Err("--from is after --to".into());
    }
    let config: Config = match &args.config {
        Some(path) => {
            let text =
                std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?
        }
        None => Config::default(),
    };
    let pick = |cli: Vec<String>, file: Vec<String>| if cli.is_empty() { file } else { cli };
    let mut users = pick(args.users, config.users);
    if users.is_empty() {
        users.push(github::viewer_login()?);
    }
    let mut seen = BTreeSet::new();
    users.retain(|user| seen.insert(user.to_lowercase()));
    let include = Patterns::new(&pick(args.include, config.include))?;
    let exclude = Patterns::new(&pick(args.exclude, config.exclude))?;
    let projects = config
        .projects
        .iter()
        .map(|p| Ok((p.name.as_str(), Patterns::new(&p.repos)?)))
        .collect::<Result<Vec<_>, String>>()?;

    let keep =
        |repo: &str| (include.0.is_empty() || include.matches(repo)) && !exclude.matches(repo);
    let mut table = Table::new();
    let mut repos = BTreeSet::new();
    for user in &users {
        eprintln!("fetching {user}");
        for event in github::fetch(user, args.from, args.to)? {
            if keep(&event.repo) {
                let project = project_of(&projects, &event.repo);
                let key = (project, event.repo, user.clone());
                table.entry(key).or_default()[event.metric] += event.count;
            }
        }
        // Releases in the period can ship work from the year before --from.
        let lookback = (args.from - Days::new(365), args.from - Days::new(1));
        repos.extend(
            github::contributions(user, lookback.0, lookback.1)?
                .into_iter()
                .map(|event| event.repo)
                .filter(|repo| keep(repo)),
        );
    }

    // Releases of every repo with activity in the period or the year before.
    repos.extend(table.keys().map(|k| k.1.clone()));
    let repos: Vec<String> = repos.into_iter().collect();
    eprintln!("fetching releases of {} repositories", repos.len());
    let mut found = Vec::new();
    let mut unchecked = 0;
    for (repo, result) in repos
        .iter()
        .zip(github::releases(&repos, args.from, args.to))
    {
        match result {
            Ok(list) => found.extend(list.into_iter().map(|release| (repo, release))),
            Err(e) => {
                eprintln!("warning: {repo}: {e}");
                unchecked += 1;
            }
        }
    }
    eprintln!("checking {} releases", found.len());
    let credited = parallel(&found, 8, |(repo, release)| {
        credited_users(repo, release, &users).inspect_err(|e| eprintln!("warning: {e}"))
    });
    unchecked += credited.iter().filter(|users| users.is_err()).count();
    let mut releases: Vec<ReleaseRow> = found
        .into_iter()
        .zip(credited)
        .filter_map(|(found, users)| Some((found, users.ok()?)))
        .filter(|(_, users)| !users.is_empty())
        .map(|((repo, release), users)| ReleaseRow {
            project: project_of(&projects, repo),
            repo: repo.clone(),
            release,
            users,
        })
        .collect();
    releases.sort_by(|a, b| {
        (&a.project, &a.release.published).cmp(&(&b.project, &b.release.published))
    });

    let report = render(&table, &releases, unchecked, &users, args.from, args.to);
    match &args.output {
        Some(path) => {
            std::fs::write(path, report).map_err(|e| format!("{}: {e}", path.display()))?
        }
        None => print!("{report}"),
    }
    if let Some(path) = &args.json {
        let json =
            serde_json::to_string_pretty(&to_json(&table, &releases)).map_err(|e| e.to_string())?;
        std::fs::write(path, json + "\n").map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// Runs `f` on every item with `workers` threads, keeping the item order.
fn parallel<T: Sync, R: Send>(items: &[T], workers: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<std::sync::Mutex<Option<R>>> =
        items.iter().map(|_| Default::default()).collect();
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    *results[i].lock().unwrap() = Some(f(item));
                }
            });
        }
    });
    results
        .into_iter()
        .map(|r| r.into_inner().unwrap().unwrap())
        .collect()
}

/// The `users` who contributed to `release`.
fn credited_users(
    repo: &str,
    release: &github::Release,
    users: &[String],
) -> Result<BTreeSet<String>, String> {
    let Some(logins) = github::contributors(repo, release)? else {
        // First release: anyone with a commit in it or a review merged before it.
        let mut credited = BTreeSet::new();
        for user in users {
            if github::has_commits(repo, &release.tag, user)?
                || github::reviewed_before(repo, user, &release.published)?
            {
                credited.insert(user.clone());
            }
        }
        return Ok(credited);
    };
    Ok(users
        .iter()
        .filter(|u| logins.contains(&u.to_lowercase()))
        .cloned()
        .collect())
}

/// First project whose patterns match, else the repo owner.
fn project_of(projects: &[(&str, Patterns)], repo: &str) -> String {
    projects
        .iter()
        .find(|(_, patterns)| patterns.matches(repo))
        .map_or_else(
            || repo.split('/').next().unwrap_or(repo).to_string(),
            |(name, _)| name.to_string(),
        )
}

fn to_json(table: &Table, releases: &[ReleaseRow]) -> serde_json::Value {
    let rows: BTreeMap<Key, Counts> = totals_by(table, releases, Key::clone).into_iter().collect();
    let counts: Vec<_> = rows
        .iter()
        .map(|((project, repo, user), counts)| {
            let mut row = serde_json::json!({ "project": project, "repo": repo, "user": user });
            for (name, count) in METRICS.iter().zip(counts) {
                row[name.to_lowercase().replace(' ', "_")] = (*count).into();
            }
            row
        })
        .collect();
    let releases: Vec<_> = releases
        .iter()
        .map(|r| {
            serde_json::json!({
                "project": r.project,
                "repo": r.repo,
                "tag": r.release.tag,
                "url": r.release.url,
                "published": r.release.published,
                "users": r.users,
            })
        })
        .collect();
    serde_json::json!({ "counts": counts, "releases": releases })
}

/// Sums counts by `key`, busiest first. A release counts once per key, however many users share it.
fn totals_by<K: Ord>(
    table: &Table,
    releases: &[ReleaseRow],
    key: impl Fn(&Key) -> K,
) -> Vec<(K, Counts)> {
    let mut sums: BTreeMap<K, Counts> = BTreeMap::new();
    for (k, counts) in table {
        let sum = sums.entry(key(k)).or_default();
        sum.iter_mut().zip(counts).for_each(|(s, c)| *s += c);
    }
    for r in releases {
        let keys: BTreeSet<K> = r
            .users
            .iter()
            .map(|user| key(&(r.project.clone(), r.repo.clone(), user.clone())))
            .collect();
        for k in keys {
            sums.entry(k).or_default()[github::RELEASES] += 1;
        }
    }
    let mut rows: Vec<_> = sums.into_iter().collect();
    rows.sort_by_key(|(_, counts)| std::cmp::Reverse(counts.iter().sum::<u64>()));
    rows
}

fn counts_md(out: &mut String, headers: &[&str], rows: &[(Vec<String>, Counts)]) {
    let header: Vec<&str> = headers.iter().copied().chain(METRICS).collect();
    let rows: Vec<Vec<String>> = rows
        .iter()
        .map(|(labels, counts)| {
            labels
                .iter()
                .cloned()
                .chain(counts.iter().map(u64::to_string))
                .collect()
        })
        .collect();
    table_md(out, &header, METRICS.len(), &rows);
}

/// Writes a table padded the way prettier formats it. The last `right` columns align right.
fn table_md(out: &mut String, header: &[&str], right: usize, rows: &[Vec<String>]) {
    let left = header.len() - right;
    let mut widths: Vec<usize> = header.iter().map(|h| h.chars().count().max(3)).collect();
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let mut line = |cells: Vec<String>| writeln!(out, "| {} |", cells.join(" | ")).unwrap();
    let pad = |i: usize, cell: &str| match i < left {
        true => format!("{cell:<0$}", widths[i]),
        false => format!("{cell:>0$}", widths[i]),
    };
    line(header.iter().enumerate().map(|(i, h)| pad(i, h)).collect());
    line(
        widths
            .iter()
            .enumerate()
            .map(|(i, &w)| match i < left {
                true => "-".repeat(w),
                false => "-".repeat(w - 1) + ":",
            })
            .collect(),
    );
    for row in rows {
        line(row.iter().enumerate().map(|(i, c)| pad(i, c)).collect());
    }
    out.push('\n');
}

/// `text` broken at spaces into lines of at most 80 characters, as markdownlint wants.
fn wrap(text: &str) -> String {
    let mut out = String::new();
    let mut width = 0;
    for word in text.split(' ') {
        if width > 0 && width + 1 + word.len() > 80 {
            out.push('\n');
            width = 0;
        } else if width > 0 {
            out.push(' ');
            width += 1;
        }
        out.push_str(word);
        width += word.len();
    }
    out
}

fn render(
    table: &Table,
    releases: &[ReleaseRow],
    unchecked: usize,
    users: &[String],
    from: NaiveDate,
    to: NaiveDate,
) -> String {
    let mut out = format!("# GitHub activity, {from} to {to}\n\n");
    let logins: Vec<String> = users.iter().map(|u| format!("@{u}")).collect();
    writeln!(out, "{}\n", wrap(&format!("Users: {}", logins.join(", ")))).unwrap();
    if unchecked > 0 {
        let incomplete = format!(
            "**Incomplete:** {unchecked} repositories or releases could not be checked for releases, see the warnings."
        );
        writeln!(out, "{}\n", wrap(&incomplete)).unwrap();
    }
    let rows = totals_by(table, releases, Key::clone);
    if rows.is_empty() {
        out.push_str("No activity found.\n");
        return out;
    }

    let total = totals_by(table, releases, |_| ())[0].1;
    let with_total = |rows: &[(String, Counts)]| -> Vec<(Vec<String>, Counts)> {
        rows.iter()
            .map(|(label, counts)| (vec![label.clone()], *counts))
            .chain([(vec!["**Total**".to_string()], total)])
            .collect()
    };

    out.push_str("## By project\n\n");
    let by_project = totals_by(table, releases, |k| k.0.clone());
    counts_md(&mut out, &["Project"], &with_total(&by_project));
    if users.len() > 1 {
        out.push_str("## By user\n\n");
        let by_user = totals_by(table, releases, |k| format!("@{}", k.2));
        counts_md(&mut out, &["User"], &with_total(&by_user));
    }

    if !releases.is_empty() {
        out.push_str("## Releases\n\n");
        let rows: Vec<Vec<String>> = releases
            .iter()
            .map(|r| {
                let users: Vec<String> = r.users.iter().map(|u| format!("@{u}")).collect();
                vec![
                    r.project.clone(),
                    r.repo.clone(),
                    format!("[{}]({})", r.release.tag, r.release.url),
                    r.release.published.get(..10).unwrap_or_default().into(),
                    users.join(", "),
                ]
            })
            .collect();
        let header = ["Project", "Repository", "Release", "Published", "Users"];
        table_md(&mut out, &header, 0, &rows);
    }

    out.push_str("## Details\n");
    for (project, _) in &by_project {
        writeln!(out, "\n### {project}\n").unwrap();
        let details: Vec<_> = rows
            .iter()
            .filter(|((p, ..), _)| p == project)
            .map(|((_, repo, user), counts)| (vec![repo.clone(), format!("@{user}")], *counts))
            .collect();
        counts_md(&mut out, &["Repository", "User"], &details);
    }
    out.push_str(&wrap(
        "Repositories outside the config projects are grouped under their owner (org or user). \
         Commits count default branches only. Comments are issue and PR conversation comments. \
         Releases count each user once per release they authored, reviewed or committed to; \
         project totals count each release once. \
         Private repositories count only when the gh token can see them. \
         These counts show where work happened, not its value: \
         when a measure becomes a target, it ceases to be a good measure (Goodhart's law).",
    ));
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patterns(p: &[&str]) -> Patterns {
        Patterns::new(&p.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn bare_name_matches_owner_only() {
        let p = patterns(&["nf-core"]);
        assert!(p.matches("nf-core/sarek"));
        assert!(p.matches("NF-CORE/Sarek"));
        assert!(!p.matches("nf-core-fork/sarek"));
    }

    #[test]
    fn glob_matches_repo() {
        let p = patterns(&["nf-core/download*cache"]);
        assert!(p.matches("nf-core/downloadvepcache"));
        assert!(!p.matches("nf-core/sarek"));
    }

    #[test]
    fn first_project_wins_then_owner() {
        let projects = vec![
            ("Sarek", patterns(&["nf-core/sarek"])),
            ("nf-core", patterns(&["nf-core"])),
        ];
        assert_eq!(project_of(&projects, "nf-core/sarek"), "Sarek");
        assert_eq!(project_of(&projects, "nf-core/rnaseq"), "nf-core");
        assert_eq!(project_of(&projects, "maxulysse/nf-arts"), "maxulysse");
    }

    /// `md` without the table padding.
    fn squash(md: &str) -> String {
        md.split(' ')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn table_md_pads_like_prettier() {
        let mut out = String::new();
        let rows = [["nf-core", "12"], ["**Total**", "3"]].map(|r| r.map(String::from).to_vec());
        table_md(&mut out, &["Project", "N"], 1, &rows);
        assert_eq!(
            out,
            "| Project   |   N |\n\
             | --------- | --: |\n\
             | nf-core   |  12 |\n\
             | **Total** |   3 |\n\n"
        );
    }

    #[test]
    fn wrap_breaks_at_80() {
        let text = ["word"; 30].join(" ");
        let wrapped = wrap(&text);
        assert!(wrapped.lines().all(|line| line.len() <= 80));
        assert_eq!(wrapped.replace('\n', " "), text);
    }

    #[test]
    fn render_sorts_and_totals() {
        let mut table = Table::new();
        table.insert(
            ("A".into(), "o/a".into(), "u".into()),
            [1, 0, 0, 0, 0, 0, 0],
        );
        table.insert(
            ("B".into(), "o/b".into(), "u".into()),
            [5, 1, 1, 0, 0, 2, 0],
        );
        let day = NaiveDate::from_ymd_opt(2026, 10, 1).unwrap();
        let release = github::Release {
            tag: "1.0.0".into(),
            url: "https://x/1.0.0".into(),
            published: "2026-10-01T10:00:00Z".into(),
            older: Vec::new(),
        };
        let row = ReleaseRow {
            project: "B".into(),
            repo: "o/b".into(),
            release,
            users: ["u".to_string()].into(),
        };
        let md = squash(&render(&table, &[row], 0, &["u".into()], day, day));
        assert!(md.find("| B | 5").unwrap() < md.find("| A | 1").unwrap());
        assert!(md.contains("| **Total** | 6 | 1 | 1 | 0 | 0 | 2 | 1 |"));
        assert!(md.contains("| B | o/b | [1.0.0](https://x/1.0.0) | 2026-10-01 | @u |"));
        assert!(!md.contains("## By user"));
    }

    #[test]
    fn totals_count_shared_releases_once() {
        let release = github::Release {
            tag: "1.0.0".into(),
            url: "https://x/1.0.0".into(),
            published: "2026-10-01T10:00:00Z".into(),
            older: Vec::new(),
        };
        let row = ReleaseRow {
            project: "A".into(),
            repo: "o/a".into(),
            release,
            users: ["u".to_string(), "v".to_string()].into(),
        };
        let day = NaiveDate::from_ymd_opt(2026, 10, 1).unwrap();
        let md = squash(&render(
            &Table::new(),
            &[row],
            2,
            &["u".into(), "v".into()],
            day,
            day,
        ));
        assert!(md.contains("**Incomplete:** 2 repositories or releases"));
        assert!(md.contains("| A | 0 | 0 | 0 | 0 | 0 | 0 | 1 |"));
        assert!(md.contains("| @u | 0 | 0 | 0 | 0 | 0 | 0 | 1 |"));
        assert!(md.contains("| **Total** | 0 | 0 | 0 | 0 | 0 | 0 | 1 |"));
    }

    #[test]
    fn parallel_keeps_order() {
        let items: Vec<u32> = (0..50).collect();
        assert_eq!(
            parallel(&items, 8, |i| i * 2),
            (0..50).map(|i| i * 2).collect::<Vec<_>>()
        );
    }
}
