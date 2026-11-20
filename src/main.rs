mod github;

use chrono::NaiveDate;
use clap::Parser;
use github::METRICS;
use glob::Pattern;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

/// Report GitHub activity (commits, PRs, reviews, issues, comments) of users over a period,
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

/// Counts per (project, repo, user).
type Table = BTreeMap<(String, String, String), Counts>;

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
    let include = Patterns::new(&pick(args.include, config.include))?;
    let exclude = Patterns::new(&pick(args.exclude, config.exclude))?;
    let projects = config
        .projects
        .iter()
        .map(|p| Ok((p.name.as_str(), Patterns::new(&p.repos)?)))
        .collect::<Result<Vec<_>, String>>()?;

    let mut table = Table::new();
    for user in &users {
        eprintln!("fetching {user}");
        for event in github::fetch(user, args.from, args.to)? {
            if (!include.0.is_empty() && !include.matches(&event.repo))
                || exclude.matches(&event.repo)
            {
                continue;
            }
            let project = project_of(&projects, &event.repo);
            let key = (project, event.repo, user.clone());
            table.entry(key).or_default()[event.metric] += event.count;
        }
    }

    let report = render(&table, &users, args.from, args.to);
    match &args.output {
        Some(path) => {
            std::fs::write(path, report).map_err(|e| format!("{}: {e}", path.display()))?
        }
        None => print!("{report}"),
    }
    if let Some(path) = &args.json {
        let json = serde_json::to_string_pretty(&to_json(&table)).map_err(|e| e.to_string())?;
        std::fs::write(path, json + "\n").map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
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

fn to_json(table: &Table) -> serde_json::Value {
    table
        .iter()
        .map(|((project, repo, user), counts)| {
            let mut row = serde_json::json!({ "project": project, "repo": repo, "user": user });
            for (name, count) in METRICS.iter().zip(counts) {
                row[name.to_lowercase().replace(' ', "_")] = (*count).into();
            }
            row
        })
        .collect()
}

/// Sums counts by `key`, busiest first.
fn totals_by(
    table: &Table,
    key: impl Fn(&(String, String, String)) -> String,
) -> Vec<(String, Counts)> {
    let mut sums: BTreeMap<String, Counts> = BTreeMap::new();
    for (k, counts) in table {
        let sum = sums.entry(key(k)).or_default();
        sum.iter_mut().zip(counts).for_each(|(s, c)| *s += c);
    }
    let mut rows: Vec<_> = sums.into_iter().collect();
    rows.sort_by_key(|(_, counts)| std::cmp::Reverse(counts.iter().sum::<u64>()));
    rows
}

fn table_md(out: &mut String, headers: &[&str], rows: &[(Vec<String>, Counts)]) {
    let header: Vec<&str> = headers.iter().copied().chain(METRICS).collect();
    let align: Vec<&str> = headers
        .iter()
        .map(|_| "---")
        .chain(METRICS.map(|_| "--:"))
        .collect();
    writeln!(out, "| {} |\n| {} |", header.join(" | "), align.join(" | ")).unwrap();
    for (labels, counts) in rows {
        let cells: Vec<String> = labels
            .iter()
            .cloned()
            .chain(counts.iter().map(u64::to_string))
            .collect();
        writeln!(out, "| {} |", cells.join(" | ")).unwrap();
    }
    out.push('\n');
}

fn render(table: &Table, users: &[String], from: NaiveDate, to: NaiveDate) -> String {
    let mut out = format!("# GitHub activity, {from} to {to}\n\n");
    let logins: Vec<String> = users.iter().map(|u| format!("@{u}")).collect();
    writeln!(out, "Users: {}\n", logins.join(", ")).unwrap();
    if table.is_empty() {
        out.push_str("No activity found.\n");
        return out;
    }

    let mut total: Counts = Default::default();
    table
        .values()
        .for_each(|c| total.iter_mut().zip(c).for_each(|(t, c)| *t += c));
    let with_total = |rows: Vec<(String, Counts)>| -> Vec<(Vec<String>, Counts)> {
        rows.into_iter()
            .map(|(label, counts)| (vec![label], counts))
            .chain([(vec!["**Total**".to_string()], total)])
            .collect()
    };

    out.push_str("## By project\n\n");
    table_md(
        &mut out,
        &["Project"],
        &with_total(totals_by(table, |k| k.0.clone())),
    );
    if users.len() > 1 {
        out.push_str("## By user\n\n");
        let rows = totals_by(table, |k| format!("@{}", k.2));
        table_md(&mut out, &["User"], &with_total(rows));
    }

    out.push_str("## Details\n");
    for (project, _) in totals_by(table, |k| k.0.clone()) {
        writeln!(out, "\n### {project}\n").unwrap();
        let mut rows: Vec<_> = table
            .iter()
            .filter(|((p, ..), _)| *p == project)
            .map(|((_, repo, user), counts)| (vec![repo.clone(), format!("@{user}")], *counts))
            .collect();
        rows.sort_by_key(|(_, counts)| std::cmp::Reverse(counts.iter().sum::<u64>()));
        table_md(&mut out, &["Repository", "User"], &rows);
    }
    out.push_str(
        "Commits count default branches only. Comments are issue and PR conversation comments. \
         Private repositories count only when the gh token can see them.\n",
    );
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

    #[test]
    fn render_sorts_and_totals() {
        let mut table = Table::new();
        table.insert(("A".into(), "o/a".into(), "u".into()), [1, 0, 0, 0, 0, 0]);
        table.insert(("B".into(), "o/b".into(), "u".into()), [5, 1, 1, 0, 0, 2]);
        let day = NaiveDate::from_ymd_opt(2026, 10, 1).unwrap();
        let md = render(&table, &["u".into()], day, day);
        assert!(md.find("| B | 5").unwrap() < md.find("| A | 1").unwrap());
        assert!(md.contains("| **Total** | 6 | 1 | 1 | 0 | 0 | 2 |"));
        assert!(!md.contains("## By user"));
    }
}
