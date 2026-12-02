use chrono::{Days, NaiveDate};
use serde_json::Value;
use std::collections::BTreeSet;
use std::process::Command;
use std::time::Duration;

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

/// Runs `gh api` with `args`. When rate limited or on a server error, waits a minute and retries,
/// up to 3 times.
fn gh_api(args: &[String]) -> Result<Vec<u8>, String> {
    let mut retries = 0;
    loop {
        let out = Command::new("gh")
            .arg("api")
            .args(args)
            .output()
            .map_err(|e| format!("cannot run gh: {e}"))?;
        if out.status.success() {
            return Ok(out.stdout);
        }
        let error = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let transient = error.to_lowercase().contains("rate limit") || error.contains("HTTP 50");
        if retries == 3 || !transient {
            return Err(error);
        }
        retries += 1;
        eprintln!("retrying in 60s: {error}");
        std::thread::sleep(Duration::from_secs(60));
    }
}

fn graphql(query: &str, vars: &[(&str, &str)]) -> Result<Value, String> {
    let mut args = vec!["graphql".to_string(), "-f".into(), format!("query={query}")];
    for (key, value) in vars {
        args.extend(["-f".into(), format!("{key}={value}")]);
    }
    let mut value: Value = serde_json::from_slice(&gh_api(&args)?).map_err(|e| e.to_string())?;
    if let Some(errors) = value.get("errors") {
        return Err(errors.to_string());
    }
    Ok(value["data"].take())
}

/// Runs `fields` in one query, aliased `a0`, `a1`…, and returns their values in order.
fn aliased(params: &str, fields: &[String], vars: &[(&str, &str)]) -> Result<Vec<Value>, String> {
    let body: String = fields
        .iter()
        .enumerate()
        .map(|(i, field)| format!("a{i}: {field}\n"))
        .collect();
    let mut data = graphql(&format!("query{params} {{\n{body}}}"), vars)?;
    Ok((0..fields.len())
        .map(|i| data[format!("a{i}")].take())
        .collect())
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
pub fn contributions(login: &str, from: NaiveDate, to: NaiveDate) -> Result<Vec<Event>, String> {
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
                    repo: repo_name(entry),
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
    issueCount
    pageInfo { hasNextPage endCursor }
    nodes { ... on PullRequest { repository { nameWithOwner } } }
  }
}
"#;

/// `(sha, author login)`.
type Commit = (String, String);

/// Halves the period while a search finds more than GitHub's 1000-result cap.
fn merged_prs(login: &str, from: NaiveDate, to: NaiveDate) -> Result<Vec<Event>, String> {
    let query = format!("is:pr is:merged author:{login} merged:{from}..{to}");
    let mut page = search_page(&query, None)?;
    if page["issueCount"].as_u64().unwrap_or(0) > 1000 && from < to {
        let mid = from + Days::new((to - from).num_days() as u64 / 2);
        let mut events = merged_prs(login, from, mid)?;
        events.extend(merged_prs(login, mid + Days::new(1), to)?);
        return Ok(events);
    }
    let mut events = Vec::new();
    loop {
        events.extend(nodes(&page).map(|node| Event {
            repo: repo_name(node),
            metric: PRS_MERGED,
            count: 1,
        }));
        match next_cursor(&page) {
            Some(cursor) => page = search_page(&query, Some(&cursor))?,
            None => return Ok(events),
        }
    }
}

fn search_page(query: &str, after: Option<&str>) -> Result<Value, String> {
    let mut vars = vec![("q", query)];
    vars.extend(after.map(|cursor| ("after", cursor)));
    Ok(graphql(SEARCH, &vars)?["search"].take())
}

pub struct Release {
    pub tag: String,
    pub url: String,
    pub published: String,
    /// Tag and publication time of up to 10 older releases, newest first.
    pub older: Vec<(String, String)>,
}

// shortcut: only the 100 newest releases are read, page them for repos releasing more since --from.
const RELEASES_FIELDS: &str = "releases(first: 100, orderBy: {field: CREATED_AT, direction: DESC}) { nodes { tagName url publishedAt isDraft } }";

/// Releases published between `from` and `to` of each of `repos`, in order, 20 repos per query.
/// A failed batch is retried repo by repo, so one bad repo does not hide the others.
pub fn releases(
    repos: &[String],
    from: NaiveDate,
    to: NaiveDate,
) -> Vec<Result<Vec<Release>, String>> {
    let mut found = Vec::new();
    for batch in repos.chunks(20) {
        match query_releases(batch) {
            Ok(nodes) => found.extend(nodes.into_iter().map(Ok)),
            Err(_) => {
                found.extend(batch.iter().map(|repo| {
                    query_releases(std::slice::from_ref(repo)).map(|mut n| n.remove(0))
                }))
            }
        }
    }
    found
        .into_iter()
        .map(|nodes| nodes.map(|nodes| in_period(&nodes, from, to)))
        .collect()
}

/// The release nodes of each of `repos`, in one query.
fn query_releases(repos: &[String]) -> Result<Vec<Value>, String> {
    // GitHub owner and repository names are [A-Za-z0-9._-], so need no escaping.
    let fields: Vec<String> = repos
        .iter()
        .map(|repo| {
            let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
            format!("repository(owner: \"{owner}\", name: \"{name}\") {{ {RELEASES_FIELDS} }}")
        })
        .collect();
    Ok(aliased("", &fields, &[])?
        .into_iter()
        .map(|mut repository| repository["releases"]["nodes"].take())
        .collect())
}

/// Non-draft releases among `nodes` published between `from` and `to`.
fn in_period(nodes: &Value, from: NaiveDate, to: NaiveDate) -> Vec<Release> {
    let mut published: Vec<(String, String, String)> = nodes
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
    published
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
        .collect()
}

/// Lowercase logins of the authors of the commits of `release` since the older release picked by
/// `base_range`, and of the authors and reviewers of their PRs. `None` for a first release.
pub fn contributors(repo: &str, release: &Release) -> Result<Option<BTreeSet<String>>, String> {
    if release.older.is_empty() {
        return Ok(None);
    }
    let (commits, since) = base_range(&release.older, |base| compare(repo, base, &release.tag))?
        .ok_or_else(|| format!("{repo} {}: no older release shares history", release.tag))?;
    logins_since(repo, commits, since).map(Some)
}

/// The commits since the newest of the `older` releases (tag, publication time) that `compare`
/// finds behind the release (skipping releases from other branches), else since the newest one
/// it shares history with, and that release's publication time.
fn base_range(
    older: &[(String, String)],
    compare: impl Fn(&str) -> Result<(String, Vec<Commit>), String>,
) -> Result<Option<(Vec<Commit>, &str)>, String> {
    let mut diverged = None;
    for (base, since) in older {
        let (status, commits) = match compare(base) {
            Ok(found) => found,
            // Unrelated histories.
            Err(e) if e.contains("HTTP 404") => continue,
            Err(e) => return Err(e),
        };
        match status.as_str() {
            "ahead" | "identical" => return Ok(Some((commits, since.as_str()))),
            "diverged" => _ = diverged.get_or_insert((commits, since.as_str())),
            _ => {}
        }
    }
    Ok(diverged)
}

/// Logins credited for `commits`, made since an older release published at `since`.
fn logins_since(repo: &str, commits: Vec<Commit>, since: &str) -> Result<BTreeSet<String>, String> {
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
    Ok(logins)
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
    // Many commits share a PR, so find the PR ids first and fetch each PR once.
    let mut ids = BTreeSet::new();
    for batch in shas.chunks(100) {
        let fields: Vec<String> = batch
            .iter()
            .map(|sha| {
                format!(
                    "repository(owner: $owner, name: $name) {{ object(oid: \"{sha}\") {{ ... on Commit {{ \
                     associatedPullRequests(first: 1) {{ nodes {{ id }} }} }} }} }}"
                )
            })
            .collect();
        let vars = [("owner", owner), ("name", name)];
        for repository in aliased("($owner: String!, $name: String!)", &fields, &vars)? {
            ids.extend(
                nodes(&repository["object"]["associatedPullRequests"])
                    .filter_map(|pr| pr["id"].as_str().map(str::to_string)),
            );
        }
    }
    let commits = if with_commits {
        "commits(last: 250) { nodes { commit { oid committedDate author { user { login } } } } }"
    } else {
        ""
    };
    let ids: Vec<String> = ids.into_iter().collect();
    let mut prs = Vec::new();
    for batch in ids.chunks(20) {
        // GitHub node ids are [A-Za-z0-9_=-], so need no escaping.
        let fields: Vec<String> = batch
            .iter()
            .map(|id| {
                format!(
                    "node(id: \"{id}\") {{ ... on PullRequest {{ mergedAt author {{ login }} \
                     reviews(first: 100) {{ nodes {{ author {{ login }} }} }} {commits} }} }}"
                )
            })
            .collect();
        prs.extend(aliased("", &fields, &[])?);
    }
    Ok(credit(&prs, since, logins))
}

/// Parses the PRs of a `pull_requests` query. `since` drops the PRs and commits
/// of the previous release that post-release syncs bring back.
fn credit(prs: &[Value], since: &str, logins: &mut BTreeSet<String>) -> Vec<String> {
    let login = |user: &Value| user["login"].as_str().unwrap_or_default().to_lowercase();
    let mut inner = Vec::new();
    for pr in prs {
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
    inner
}

/// The compare status of `tag` against `base`, and the commits of `tag` missing from `base`.
fn compare(repo: &str, base: &str, tag: &str) -> Result<(String, Vec<Commit>), String> {
    let path = format!("repos/{repo}/compare/{base}...{tag}?per_page=100");
    let jq = r#".status, (.commits[] | .sha + " " + (.author.login // ""))"#;
    let args = [path.as_str(), "--paginate", "--jq", jq].map(String::from);
    let out = gh_api(&args).map_err(|e| format!("{path}: {e}"))?;
    let out = String::from_utf8_lossy(&out);
    let mut lines = out.lines();
    let status = lines.next().unwrap_or_default().to_string();
    // Every page repeats the status, the only line without a space.
    let commits = lines
        .filter_map(|line| line.split_once(' '))
        .map(|(sha, login)| (sha.to_string(), login.to_string()))
        .collect();
    Ok((status, commits))
}

/// Whether `user` authored any commit reachable from `tag`.
pub fn has_commits(repo: &str, tag: &str, user: &str) -> Result<bool, String> {
    let path = format!("repos/{repo}/commits");
    // Fields, not a hand-built query string, so gh encodes tags such as `1.0.0+build`.
    let args = [
        "-X",
        "GET",
        &path,
        "-f",
        &format!("sha={tag}"),
        "-f",
        &format!("author={user}"),
        "-f",
        "per_page=1",
        "--jq",
        ".[].sha",
    ]
    .map(String::from);
    let out = gh_api(&args).map_err(|e| format!("{path} {tag}: {e}"))?;
    Ok(!out.trim_ascii().is_empty())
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
        let (page, more) = comment_page(connection, &from, &to);
        events.extend(page);
        match next_cursor(connection) {
            Some(cursor) if more => after = Some(cursor),
            _ => return Ok(events),
        }
    }
}

/// The comments of one page created between `from` and `to`, and whether older pages can hold more.
fn comment_page(connection: &Value, from: &str, to: &str) -> (Vec<Event>, bool) {
    let events = nodes(connection)
        .filter(|node| (from..=to).contains(&day(&node["createdAt"])))
        .map(|node| Event {
            repo: repo_name(node),
            metric: COMMENTS,
            count: 1,
        })
        .collect();
    // createdAt <= updatedAt, so once updates predate the period, so do creations.
    let more = nodes(connection)
        .last()
        .is_some_and(|n| day(&n["updatedAt"]) >= from);
    (events, more)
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

fn repo_name(node: &Value) -> String {
    node["repository"]["nameWithOwner"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_period_keeps_published_releases_with_older_ones() {
        let nodes = serde_json::json!([
            { "tagName": "0.9", "url": "u0.9", "publishedAt": "2026-09-30T23:59:59Z", "isDraft": false },
            { "tagName": "1.1", "url": "u1.1", "publishedAt": "2026-10-31T10:00:00Z", "isDraft": false },
            { "tagName": "draft", "url": "ud", "publishedAt": null, "isDraft": true },
            { "tagName": "1.2", "url": "u1.2", "publishedAt": "2026-11-01T00:00:00Z", "isDraft": false },
            { "tagName": "1.0", "url": "u1.0", "publishedAt": "2026-10-01T00:00:00Z", "isDraft": false }
        ]);
        let day = |d| NaiveDate::from_ymd_opt(2026, 10, d).unwrap();
        let releases = in_period(&nodes, day(1), day(31));
        let tags: Vec<_> = releases.iter().map(|r| r.tag.as_str()).collect();
        assert_eq!(tags, ["1.1", "1.0"]);
        let older: Vec<_> = releases[0]
            .older
            .iter()
            .map(|(tag, _)| tag.as_str())
            .collect();
        assert_eq!(older, ["1.0", "0.9"]);
        assert_eq!(
            releases[1].older,
            [("0.9".into(), "2026-09-30T23:59:59Z".into())]
        );
    }

    #[test]
    fn credit_skips_older_prs_and_commits() {
        let prs = serde_json::json!([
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
        ]);
        let mut logins = BTreeSet::new();
        let inner = credit(prs.as_array().unwrap(), "2026-10-01T00:00:00Z", &mut logins);
        assert_eq!(inner, ["new"]);
        assert_eq!(
            logins,
            ["coder", "releaser", "reviewer"].map(String::from).into()
        );
    }

    #[test]
    fn comment_page_stops_once_updates_predate_period() {
        let comment = |created: &str, updated: &str| {
            serde_json::json!({
                "createdAt": created,
                "updatedAt": updated,
                "repository": { "nameWithOwner": "o/r" }
            })
        };
        let page = |nodes: Vec<Value>| serde_json::json!({ "nodes": nodes });
        let (from, to) = ("2026-10-01", "2026-10-31");

        // Created before the period but edited in it: not counted, older pages may still count.
        let (events, more) = comment_page(
            &page(vec![
                comment("2026-11-01T00:00:00Z", "2026-11-02T00:00:00Z"),
                comment("2026-10-31T23:59:59Z", "2026-10-31T23:59:59Z"),
                comment("2026-10-01T00:00:00Z", "2026-10-15T00:00:00Z"),
                comment("2026-09-30T23:59:59Z", "2026-10-01T00:00:00Z"),
            ]),
            from,
            to,
        );
        assert_eq!(events.len(), 2);
        assert!(more);

        let (events, more) = comment_page(
            &page(vec![comment(
                "2026-09-01T00:00:00Z",
                "2026-09-30T23:59:59Z",
            )]),
            from,
            to,
        );
        assert!(events.is_empty());
        assert!(!more);
        assert!(!comment_page(&page(vec![]), from, to).1);
    }

    #[test]
    fn base_range_prefers_ancestor_then_diverged() {
        let older = [("2.0", "t2"), ("1.0", "t1"), ("0.9", "t0")]
            .map(|(tag, since)| (tag.to_string(), since.to_string()));
        let found = |status: &str| Ok((status.to_string(), vec![("sha".into(), "a".into())]));
        let missing = || Err("HTTP 404".to_string());

        // A hotfix of 0.9: skips the diverged 2.0 and the unrelated 1.0.
        let range = base_range(&older, |base| match base {
            "2.0" => found("diverged"),
            "1.0" => missing(),
            _ => found("ahead"),
        });
        assert_eq!(range.unwrap().unwrap().1, "t0");

        let range = base_range(&older, |base| match base {
            "2.0" => missing(),
            _ => found("diverged"),
        });
        assert_eq!(range.unwrap().unwrap().1, "t1");

        assert!(base_range(&older, |_| missing()).unwrap().is_none());
        assert!(base_range(&older, |_| Err("HTTP 500".into())).is_err());
    }
}
