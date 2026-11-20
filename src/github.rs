use chrono::{Days, NaiveDate};
use serde_json::Value;
use std::process::Command;

pub const METRICS: [&str; 6] = [
    "Commits",
    "PRs opened",
    "PRs merged",
    "Reviews",
    "Issues",
    "Comments",
];
const COMMITS: usize = 0;
const PRS_OPENED: usize = 1;
const PRS_MERGED: usize = 2;
const REVIEWS: usize = 3;
const ISSUES: usize = 4;
const COMMENTS: usize = 5;

/// One count for one metric (index into `METRICS`) in one repository.
pub struct Event {
    pub repo: String,
    pub metric: usize,
    pub count: u64,
}

fn graphql(query: &str, vars: &[(&str, &str)]) -> Result<Value, String> {
    let mut cmd = Command::new("gh");
    cmd.args(["api", "graphql", "-f", &format!("query={query}")]);
    for (key, value) in vars {
        cmd.args(["-f", &format!("{key}={value}")]);
    }
    let out = cmd.output().map_err(|e| format!("cannot run gh: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let mut value: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    if let Some(errors) = value.get("errors") {
        return Err(errors.to_string());
    }
    Ok(value["data"].take())
}

pub fn viewer_login() -> Result<String, String> {
    let data = graphql("query { viewer { login } }", &[])?;
    Ok(data["viewer"]["login"]
        .as_str()
        .unwrap_or_default()
        .to_string())
}

/// All activity of `login` between `from` and `to`, both inclusive (UTC days).
pub fn fetch(login: &str, from: NaiveDate, to: NaiveDate) -> Result<Vec<Event>, String> {
    let mut events = contributions(login, from, to)?;
    events.extend(merged_prs(login, from, to)?);
    events.extend(comments(login, from, to)?);
    Ok(events)
}

// shortcut: maxRepositories caps each metric at 100 repos per year, page by repo if someone hits it.
const CONTRIBUTIONS: &str = r#"
query($login: String!, $from: DateTime!, $to: DateTime!) {
  user(login: $login) {
    contributionsCollection(from: $from, to: $to) {
      commitContributionsByRepository(maxRepositories: 100) { repository { nameWithOwner } contributions { totalCount } }
      pullRequestContributionsByRepository(maxRepositories: 100) { repository { nameWithOwner } contributions { totalCount } }
      pullRequestReviewContributionsByRepository(maxRepositories: 100) { repository { nameWithOwner } contributions { totalCount } }
      issueContributionsByRepository(maxRepositories: 100) { repository { nameWithOwner } contributions { totalCount } }
    }
  }
}
"#;

/// Commits, opened PRs, reviews and opened issues, from the contribution graph.
/// GitHub limits one query to one year, so longer periods are split.
fn contributions(login: &str, from: NaiveDate, to: NaiveDate) -> Result<Vec<Event>, String> {
    let mut events = Vec::new();
    let mut start = from;
    while start <= to {
        let end = (start + Days::new(364)).min(to);
        let data = graphql(
            CONTRIBUTIONS,
            &[
                ("login", login),
                ("from", &format!("{start}T00:00:00Z")),
                ("to", &format!("{end}T23:59:59Z")),
            ],
        )?;
        let collection = &data["user"]["contributionsCollection"];
        for (field, metric) in [
            ("commitContributionsByRepository", COMMITS),
            ("pullRequestContributionsByRepository", PRS_OPENED),
            ("pullRequestReviewContributionsByRepository", REVIEWS),
            ("issueContributionsByRepository", ISSUES),
        ] {
            for entry in collection[field].as_array().into_iter().flatten() {
                events.push(Event {
                    repo: entry["repository"]["nameWithOwner"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    metric,
                    count: entry["contributions"]["totalCount"].as_u64().unwrap_or(0),
                });
            }
        }
        start = end + Days::new(1);
    }
    Ok(events)
}

const SEARCH: &str = r#"
query($q: String!, $after: String) {
  search(query: $q, type: ISSUE, first: 100, after: $after) {
    pageInfo { hasNextPage endCursor }
    nodes { ... on PullRequest { repository { nameWithOwner } } }
  }
}
"#;

// shortcut: GitHub search returns at most 1000 results, split the period if a user merges more.
fn merged_prs(login: &str, from: NaiveDate, to: NaiveDate) -> Result<Vec<Event>, String> {
    let query = format!("is:pr is:merged author:{login} merged:{from}..{to}");
    let mut events = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let mut vars = vec![("q", query.as_str())];
        if let Some(cursor) = &after {
            vars.push(("after", cursor.as_str()));
        }
        let data = graphql(SEARCH, &vars)?;
        let search = &data["search"];
        for node in search["nodes"].as_array().into_iter().flatten() {
            events.push(Event {
                repo: node["repository"]["nameWithOwner"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                metric: PRS_MERGED,
                count: 1,
            });
        }
        match next_cursor(search) {
            Some(cursor) => after = Some(cursor),
            None => return Ok(events),
        }
    }
}

const COMMENTS_QUERY: &str = r#"
query($login: String!, $after: String) {
  user(login: $login) {
    issueComments(first: 100, after: $after, orderBy: {field: UPDATED_AT, direction: DESC}) {
      pageInfo { hasNextPage endCursor }
      nodes { createdAt updatedAt repository { nameWithOwner } }
    }
  }
}
"#;

/// Issue and PR conversation comments. Review comments count under reviews.
/// Pages back from the newest update until comments predate the period.
fn comments(login: &str, from: NaiveDate, to: NaiveDate) -> Result<Vec<Event>, String> {
    let (from, to) = (from.to_string(), to.to_string());
    let mut events = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let mut vars = vec![("login", login)];
        if let Some(cursor) = &after {
            vars.push(("after", cursor.as_str()));
        }
        let data = graphql(COMMENTS_QUERY, &vars)?;
        let connection = &data["user"]["issueComments"];
        let nodes = connection["nodes"].as_array().cloned().unwrap_or_default();
        for node in &nodes {
            let created = day(&node["createdAt"]);
            if created >= from.as_str() && created <= to.as_str() {
                events.push(Event {
                    repo: node["repository"]["nameWithOwner"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                    metric: COMMENTS,
                    count: 1,
                });
            }
        }
        // createdAt <= updatedAt, so once updates predate the period, so do creations.
        let oldest_update = nodes.last().map_or("", |n| day(&n["updatedAt"]));
        match next_cursor(connection) {
            Some(cursor) if oldest_update >= from.as_str() => after = Some(cursor),
            _ => return Ok(events),
        }
    }
}

fn next_cursor(connection: &Value) -> Option<String> {
    let page = &connection["pageInfo"];
    page["hasNextPage"]
        .as_bool()
        .filter(|&more| more)
        .and(page["endCursor"].as_str().map(str::to_string))
}

/// The `YYYY-MM-DD` part of a GraphQL timestamp.
fn day(timestamp: &Value) -> &str {
    timestamp
        .as_str()
        .and_then(|t| t.get(..10))
        .unwrap_or_default()
}
