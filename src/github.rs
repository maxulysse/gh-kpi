use chrono::{Days, NaiveDate};
use serde_json::Value;
use std::collections::BTreeSet;
use std::process::Command;

pub const METRICS: [&str; 7] = [
    "Commits",
    "PRs opened",
    "PRs merged",
    "Reviews",
    "Issues",
    "Comments",
    "Releases",
];
const COMMITS: usize = 0;
const PRS_OPENED: usize = 1;
const PRS_MERGED: usize = 2;
const REVIEWS: usize = 3;
const ISSUES: usize = 4;
const COMMENTS: usize = 5;
pub const RELEASES: usize = 6;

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

/// `(sha, author login)`.
type Commit = (String, String);

/// Searches 30-day windows to stay under GitHub's 1000-result cap per search.
fn merged_prs(login: &str, from: NaiveDate, to: NaiveDate) -> Result<Vec<Event>, String> {
    let mut events = Vec::new();
    let mut start = from;
    while start <= to {
        let end = (start + Days::new(29)).min(to);
        let query = format!("is:pr is:merged author:{login} merged:{start}..{end}");
        let mut after: Option<String> = None;
        loop {
            let mut vars = vec![("q", query.as_str())];
            if let Some(cursor) = &after {
                vars.push(("after", cursor.as_str()));
            }
            let data = graphql(SEARCH, &vars)?;
            let search = &data["search"];
            for node in nodes(search) {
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
                None => break,
            }
        }
        start = end + Days::new(1);
    }
    Ok(events)
}

/// Repos where `login` committed, opened PRs or issues, or reviewed between `from` and `to`.
pub fn contributed_repos(
    login: &str,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<String>, String> {
    Ok(contributions(login, from, to)?
        .into_iter()
        .map(|event| event.repo)
        .collect())
}

pub struct Release {
    pub tag: String,
    pub url: String,
    pub published: String,
    /// Tag and publication time of up to 10 older releases, newest first.
    pub older: Vec<(String, String)>,
}

const RELEASES_QUERY: &str = r#"
query($owner: String!, $name: String!) {
  repository(owner: $owner, name: $name) {
    releases(first: 100, orderBy: {field: CREATED_AT, direction: DESC}) {
      nodes { tagName url publishedAt isDraft }
    }
  }
}
"#;

// shortcut: only the 100 newest releases are read, page them for repos releasing more since --from.
/// Releases of `repo` published between `from` and `to`.
pub fn releases(repo: &str, from: NaiveDate, to: NaiveDate) -> Result<Vec<Release>, String> {
    let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
    let data = graphql(RELEASES_QUERY, &[("owner", owner), ("name", name)])?;
    let mut published: Vec<(String, String, String)> = data["repository"]["releases"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n["isDraft"] == false && n["publishedAt"].is_string())
        .map(|n| {
            let field = |key: &str| n[key].as_str().unwrap_or_default().to_string();
            (field("publishedAt"), field("tagName"), field("url"))
        })
        .collect();
    published.sort_by(|a, b| b.0.cmp(&a.0));
    let (from, to) = (from.to_string(), to.to_string());
    Ok(published
        .iter()
        .enumerate()
        .filter(|(_, (date, ..))| {
            date.get(..10)
                .is_some_and(|day| (from.as_str()..=to.as_str()).contains(&day))
        })
        .map(|(i, (date, tag, url))| Release {
            tag: tag.clone(),
            url: url.clone(),
            published: date.clone(),
            older: published
                .iter()
                .skip(i + 1)
                .take(10)
                .map(|(date, tag, _)| (tag.clone(), date.clone()))
                .collect(),
        })
        .collect())
}

/// Lowercase logins of the authors of the commits since the newest older release that `release`
/// builds on (skipping releases from other branches), and of the authors and reviewers of their PRs.
/// `None` for a first release.
pub fn contributors(repo: &str, release: &Release) -> Result<Option<BTreeSet<String>>, String> {
    if release.older.is_empty() {
        return Ok(None);
    }
    for (base, since) in &release.older {
        // Unrelated histories answer 404, so an error means "not an ancestor".
        let status = rest(
            &format!("repos/{repo}/compare/{base}...{}", release.tag),
            ".status",
            false,
        );
        if status.is_ok_and(|s| matches!(s.trim(), "ahead" | "identical")) {
            let commits = compare(repo, base, &release.tag)?;
            let mut logins: BTreeSet<String> = commits
                .iter()
                .map(|(_, login)| login.to_lowercase())
                .collect();
            let shas: Vec<String> = commits.into_iter().map(|(sha, _)| sha).collect();
            // Commits of the release PRs, so a squashed `dev -> main` PR still credits the PRs merged into `dev`.
            let inner: Vec<String> = pull_requests(repo, &shas, since, true, &mut logins)?
                .into_iter()
                .filter(|sha| !shas.contains(sha))
                .collect();
            pull_requests(repo, &inner, since, false, &mut logins)?;
            return Ok(Some(logins));
        }
    }
    Err(format!(
        "{repo} {}: no older release is an ancestor",
        release.tag
    ))
}

// shortcut: reads the first 100 reviews and last 250 commits of each PR, page them for bigger PRs.
/// Adds to `logins` the authors and reviewers of the PRs merged after `since` that introduced `shas`.
/// With `with_commits`, also the authors of their commits after `since`, whose shas it returns.
fn pull_requests(
    repo: &str,
    shas: &[String],
    since: &str,
    with_commits: bool,
    logins: &mut BTreeSet<String>,
) -> Result<Vec<String>, String> {
    let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
    let commits = if with_commits {
        "commits(last: 250) { nodes { commit { oid committedDate author { user { login } } } } }"
    } else {
        ""
    };
    let mut inner = Vec::new();
    for batch in shas.chunks(20) {
        let objects: String = batch
            .iter()
            .enumerate()
            .map(|(i, sha)| {
                format!(
                    "c{i}: object(oid: \"{sha}\") {{ ... on Commit {{ associatedPullRequests(first: 1) {{ nodes {{ \
                     mergedAt author {{ login }} reviews(first: 100) {{ nodes {{ author {{ login }} }} }} {commits} }} }} }} }}\n"
                )
            })
            .collect();
        let query = format!(
            "query($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{\n{objects}}} }}"
        );
        let data = graphql(&query, &[("owner", owner), ("name", name)])?;
        inner.extend(credit(&data["repository"], since, logins));
    }
    Ok(inner)
}

/// Parses a `pull_requests` response. `since` drops the PRs and commits of the previous release
/// that post-release syncs bring back.
fn credit(repository: &Value, since: &str, logins: &mut BTreeSet<String>) -> Vec<String> {
    let login = |user: &Value| user["login"].as_str().unwrap_or_default().to_lowercase();
    let mut inner = Vec::new();
    for object in repository.as_object().into_iter().flat_map(|o| o.values()) {
        for pr in nodes(&object["associatedPullRequests"]) {
            if pr["mergedAt"].as_str().is_none_or(|merged| merged <= since) {
                continue;
            }
            logins.insert(login(&pr["author"]));
            logins.extend(nodes(&pr["reviews"]).map(|review| login(&review["author"])));
            for node in nodes(&pr["commits"]) {
                let commit = &node["commit"];
                if commit["committedDate"].as_str().unwrap_or_default() > since {
                    logins.insert(login(&commit["author"]["user"]));
                    inner.push(commit["oid"].as_str().unwrap_or_default().to_string());
                }
            }
        }
    }
    inner
}

fn compare(repo: &str, previous: &str, tag: &str) -> Result<Vec<Commit>, String> {
    let out = rest(
        &format!("repos/{repo}/compare/{previous}...{tag}?per_page=100"),
        r#".commits[] | .sha + " " + (.author.login // "")"#,
        true,
    )?;
    Ok(out
        .lines()
        .map(|line| {
            let (sha, login) = line.split_once(' ').unwrap_or((line, ""));
            (sha.to_string(), login.to_string())
        })
        .collect())
}

/// Whether `user` authored any commit reachable from `tag`.
pub fn has_commits(repo: &str, tag: &str, user: &str) -> Result<bool, String> {
    let path = format!("repos/{repo}/commits?sha={tag}&author={user}&per_page=1");
    Ok(!rest(&path, ".[].sha", false)?.trim().is_empty())
}

/// Whether `user` reviewed a PR of `repo` merged up to the day of `published`.
pub fn reviewed_before(repo: &str, user: &str, published: &str) -> Result<bool, String> {
    let query = format!(
        "repo:{repo} is:pr is:merged reviewed-by:{user} merged:<={}",
        published.get(..10).unwrap_or_default()
    );
    let data = graphql(
        "query($q: String!) { search(query: $q, type: ISSUE, first: 1) { issueCount } }",
        &[("q", &query)],
    )?;
    Ok(data["search"]["issueCount"].as_u64().unwrap_or(0) > 0)
}

fn rest(path: &str, jq: &str, paginate: bool) -> Result<String, String> {
    let mut cmd = Command::new("gh");
    cmd.args(["api", path, "--jq", jq]);
    if paginate {
        cmd.arg("--paginate");
    }
    let out = cmd.output().map_err(|e| format!("cannot run gh: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{path}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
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

fn nodes(connection: &Value) -> impl Iterator<Item = &Value> {
    connection["nodes"].as_array().into_iter().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credit_skips_older_prs_and_commits() {
        let repository = serde_json::json!({
            "c0": { "associatedPullRequests": { "nodes": [
                {
                    "mergedAt": "2026-10-02T00:00:00Z",
                    "author": { "login": "Releaser" },
                    "reviews": { "nodes": [{ "author": { "login": "reviewer" } }] },
                    "commits": { "nodes": [
                        { "commit": { "oid": "new", "committedDate": "2026-10-01T12:00:00Z", "author": { "user": { "login": "coder" } } } },
                        { "commit": { "oid": "old", "committedDate": "2026-09-01T00:00:00Z", "author": { "user": { "login": "stale" } } } }
                    ] }
                },
                { "mergedAt": "2026-09-01T00:00:00Z", "author": { "login": "synced" }, "reviews": { "nodes": [] } },
                { "mergedAt": null, "author": { "login": "open" }, "reviews": { "nodes": [] } }
            ] } }
        });
        let mut logins = BTreeSet::new();
        let inner = credit(&repository, "2026-10-01T00:00:00Z", &mut logins);
        assert_eq!(inner, ["new"]);
        assert_eq!(
            logins,
            ["coder", "releaser", "reviewer"].map(String::from).into()
        );
    }
}
