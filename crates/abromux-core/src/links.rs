//! Parsers for links the GitLab review and its ticket keys use: Jira keys,
//! merge request URLs and references, and a host's origin.

/// `PAY-1423`: a Jira project key (a capital letter, then capitals, digits
/// or `_`) and a number.
pub fn is_jira_key(s: &str) -> bool {
    let Some((project, n)) = s.split_once('-') else {
        return false;
    };
    let mut c = project.chars();
    c.next().is_some_and(|f| f.is_ascii_uppercase())
        && project.len() >= 2
        && c.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && !n.is_empty()
        && n.chars().all(|c| c.is_ascii_digit())
}

/// A merge request's web URL, `https://host[:port]/group/project/-/merge_requests/12[/diffs…]`,
/// as (host URL, project path, iid). GitLab under a sub-path isn't told
/// apart from a group: the first path segment is taken as one.
pub fn parse_mr_url(url: &str) -> Option<(String, String, u64)> {
    let (scheme, rest) = url.trim().split_once("://")?;
    let (authority, path) = rest.split_once('/')?;
    let (project, after) = path.split_once("/-/merge_requests/")?;
    let iid = after.split(['/', '?', '#']).next()?.parse().ok()?;
    (!project.is_empty()).then(|| (format!("{scheme}://{authority}"), project.to_string(), iid))
}

/// A merge request on the configured GitLab: its project's full path and
/// its number there.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MrKey {
    pub project: String,
    pub iid: u64,
}

impl MrKey {
    pub fn new(project: impl Into<String>, iid: u64) -> Self {
        Self {
            project: project.into(),
            iid,
        }
    }

    /// `group/project!12`, GitLab's own way to write it.
    pub fn reference(&self) -> String {
        format!("{}!{}", self.project, self.iid)
    }

    /// `https://host/group/project/-/merge_requests/12[/…]`, or
    /// `group/project!12`.
    pub fn parse(s: &str) -> Option<MrKey> {
        let s = s.trim();
        if let Some((project, iid)) = s.rsplit_once('!')
            && !project.contains("://")
        {
            let project = project.trim_matches('/');
            return (!project.is_empty() && project.contains('/'))
                .then(|| Some(MrKey::new(project, iid.trim().parse().ok()?)))
                .flatten();
        }
        if !(s.starts_with("https://") || s.starts_with("http://")) {
            return None;
        }
        // The key leaves the host out: one GitLab is set up at a time.
        let (_, project, iid) = parse_mr_url(s)?;
        Some(MrKey::new(&project, iid))
    }

    /// The project's last path segment.
    pub fn project_name(&self) -> &str {
        self.project.rsplit('/').next().unwrap_or(&self.project)
    }
}

use serde::{Deserialize, Serialize};

/// `https://acme.atlassian.net` from `acme.atlassian.net` or a URL on it.
pub fn origin(s: &str) -> Option<String> {
    let s = s.trim();
    let (scheme, rest) = match s.split_once("://") {
        Some((sc, r)) => (sc, r),
        None => ("https", s),
    };
    let host = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    (!host.is_empty()).then(|| format!("{scheme}://{host}"))
}

#[cfg(test)]
mod tests {
    use super::{MrKey, is_jira_key, origin};

    #[test]
    fn jira_keys() {
        assert!(is_jira_key("PAY-1423"));
        assert!(is_jira_key("AB2_C-1"));
        assert!(!is_jira_key("P-1"));
        assert!(!is_jira_key("pay-1"));
        assert!(!is_jira_key("PAY-"));
        assert!(!is_jira_key("PAY-12a"));
    }

    #[test]
    fn merge_request_refs() {
        let k = MrKey::new("acme/api", 12);
        assert_eq!(MrKey::parse("acme/api!12"), Some(k.clone()));
        assert_eq!(
            MrKey::parse("https://gitlab.example.com/acme/api/-/merge_requests/12/diffs"),
            Some(k.clone())
        );
        assert_eq!(k.reference(), "acme/api!12");
        assert_eq!(MrKey::parse("PAY-1"), None);
    }

    #[test]
    fn origins() {
        assert_eq!(
            origin("acme.atlassian.net").as_deref(),
            Some("https://acme.atlassian.net")
        );
        assert_eq!(
            origin("https://acme.atlassian.net/browse/X-1").as_deref(),
            Some("https://acme.atlassian.net")
        );
        assert_eq!(
            origin("http://localhost:8931/browse/PAY-1").as_deref(),
            Some("http://localhost:8931")
        );
    }
}
