//! Pull requests on GitHub through the GitHub CLI (`gh`): the arguments it
//! takes, the URL it prints, the branch it targets, and the sentences its
//! failures become.

pub use super::avatar::github_repo;

/// What the dialog collects before `gh pr create` runs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PrRequest {
    /// The branch the pull request merges into (`--base`).
    pub base: String,
    /// The branch with the commits to propose (`--head`).
    pub head: String,
    pub title: String,
    /// Optional; a blank body is still sent as an empty `--body`, so `gh`
    /// never prompts for one.
    pub body: String,
}

impl PrRequest {
    /// The empty field that stops the request, with its text key; `None`
    /// when base, head and title are filled.
    pub fn missing(&self) -> Option<&'static str> {
        if self.base.trim().is_empty() {
            return Some("git.pr.error.base_required");
        }
        if self.head.trim().is_empty() {
            return Some("git.pr.error.head_required");
        }
        if self.title.trim().is_empty() {
            return Some("git.pr.error.title_required");
        }
        None
    }

    /// `gh`'s arguments for creating the pull request:
    /// `pr create --base <base> --title <title> --body <body> --head <head>`.
    /// A blank body is sent as an empty `--body`, so `gh` never prompts.
    pub fn args(&self) -> Vec<String> {
        [
            "pr",
            "create",
            "--base",
            self.base.trim(),
            "--title",
            self.title.trim(),
            "--body",
            self.body.trim(),
            "--head",
            self.head.trim(),
        ]
        .map(str::to_string)
        .to_vec()
    }
}

/// A failure `gh` names that the pane explains in its own words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrFailure {
    /// `gh` has no signed-in account (`gh auth login`).
    NotSignedIn,
    /// A pull request between these branches already exists.
    AlreadyExists,
    /// The head branch has no commits the base branch lacks.
    NoCommits,
    /// The folder has no GitHub remote `gh` can open the request on.
    NoRemote,
    /// The branch isn't on the remote yet.
    NotPushed,
}

impl PrFailure {
    /// Its message's text key in the interface catalogs.
    pub fn label_key(self) -> &'static str {
        match self {
            PrFailure::NotSignedIn => "git.pr.error.not_signed_in",
            PrFailure::AlreadyExists => "git.pr.error.already_exists",
            PrFailure::NoCommits => "git.pr.error.no_commits",
            PrFailure::NoRemote => "git.pr.error.no_remote",
            PrFailure::NotPushed => "git.pr.error.not_pushed",
        }
    }

    /// The failure `raw` (what `gh` printed) names, from its wording.
    pub fn detect(raw: &str) -> Option<Self> {
        let lower = raw.to_lowercase();
        let has = |needle: &str| lower.contains(needle);
        if has("gh auth login")
            || has("not logged into any github hosts")
            || has("authentication required")
            || has("to get started with github cli")
        {
            return Some(PrFailure::NotSignedIn);
        }
        if has("already exists") {
            return Some(PrFailure::AlreadyExists);
        }
        if has("no commits between") || has("no commits in common") {
            return Some(PrFailure::NoCommits);
        }
        if has("does not exist on remote")
            || has("no such remote ref")
            || has("couldn't find remote ref")
        {
            return Some(PrFailure::NotPushed);
        }
        if has("not a git repository")
            || has("no git remotes")
            || has("none of the git remotes")
            || has("could not determine")
            || has("unable to determine")
        {
            return Some(PrFailure::NoRemote);
        }
        None
    }
}

/// `raw`, what `gh` printed when it failed, as the sentence to show: the
/// pane's own words for the cases [`PrFailure::detect`] knows, else `gh`'s
/// own message.
pub fn error_text(raw: &str, text: &dyn Fn(&'static str) -> String) -> String {
    if let Some(failure) = PrFailure::detect(raw) {
        return text(failure.label_key());
    }
    let message = raw.trim();
    if message.is_empty() {
        text("git.pr.error.failed")
    } else {
        message.to_string()
    }
}

/// The pull request URL in `gh pr create`'s output
/// (`https://github.com/<owner>/<repo>/pull/<number>`).
pub fn parse_pr_url(output: &str) -> Option<String> {
    output
        .split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '(' | ')'))
        .find_map(|token| {
            let token = token.trim_end_matches(['.', ',', ';', ':']);
            is_pr_url(token).then(|| token.to_string())
        })
}

/// `https://github.com/<owner>/<repo>/pull/<number>`, and nothing wider.
fn is_pr_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"));
    let Some(rest) = rest else { return false };
    let mut parts = rest.split('/');
    let (Some(owner), Some(repo), Some("pull"), Some(number)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    parts.next().is_none()
        && !owner.is_empty()
        && !repo.is_empty()
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
}

/// The dialog's title when none is typed: the last commit's summary, else
/// the branch name.
pub fn default_title(branch: &str, last_subject: Option<&str>) -> String {
    match last_subject.map(str::trim).filter(|s| !s.is_empty()) {
        Some(subject) => subject.to_string(),
        None => branch.trim().to_string(),
    }
}

/// The base branch a new pull request merges into: the remote's default
/// branch when known, else `main` or `master` when the repository has it,
/// else the first local branch that isn't `head`.
pub fn default_base(remote_head: Option<&str>, branches: &[String], head: &str) -> String {
    if let Some(default) = remote_head.map(str::trim).filter(|name| !name.is_empty()) {
        return default.to_string();
    }
    for candidate in ["main", "master"] {
        if branches.iter().any(|branch| branch == candidate) {
            return candidate.to_string();
        }
    }
    branches
        .iter()
        .find(|branch| branch.as_str() != head.trim())
        .cloned()
        .unwrap_or_else(|| "main".to_string())
}

/// The dialog's copy before creating a pull request: the branches it joins
/// and the GitHub repository it opens on, already in the interface language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirmation {
    pub title: String,
    pub description: String,
    pub ok: String,
}

/// The confirmation for proposing `head` against `base` on `repo`
/// (`owner`, `name`), in the interface language `text` reads.
pub fn confirmation(
    base: &str,
    head: &str,
    repo: Option<&(String, String)>,
    text: &dyn Fn(&'static str) -> String,
) -> Confirmation {
    let (base, head) = (base.trim(), head.trim());
    let repo = repo
        .map(|(owner, name)| format!("{owner}/{name}"))
        .unwrap_or_else(|| "GitHub".to_string());
    let title = fill(
        &text("git.pr.confirm.title"),
        &[("{head}", head), ("{base}", base)],
    );
    let description = fill(
        &text("git.pr.confirm.why"),
        &[("{repo}", &repo), ("{head}", head), ("{base}", base)],
    );
    Confirmation {
        title,
        description,
        ok: text("git.pr.confirm.ok"),
    }
}

fn fill(template: &str, slots: &[(&str, &str)]) -> String {
    let mut out = template.to_string();
    for (slot, value) in slots {
        out = out.replace(slot, value);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locale::Catalog;

    fn text_in(language: &'static str) -> impl Fn(&'static str) -> String {
        let catalog = Catalog::builtin();
        move |key| catalog.text(language, key).to_string()
    }

    fn request() -> PrRequest {
        PrRequest {
            base: "main".into(),
            head: "feat/quick-look".into(),
            title: "Quick look in the diff".into(),
            body: "Adds a split toggle.".into(),
        }
    }

    #[test]
    fn the_argv_is_the_exact_gh_pr_create_command() {
        assert_eq!(
            request().args(),
            vec![
                "pr".to_string(),
                "create".to_string(),
                "--base".to_string(),
                "main".to_string(),
                "--title".to_string(),
                "Quick look in the diff".to_string(),
                "--body".to_string(),
                "Adds a split toggle.".to_string(),
                "--head".to_string(),
                "feat/quick-look".to_string(),
            ]
        );
    }

    #[test]
    fn fields_are_trimmed_and_a_blank_body_is_still_sent() {
        let args = PrRequest {
            base: "  main ".into(),
            head: " feat ".into(),
            title: " Title ".into(),
            body: "   ".into(),
        }
        .args();
        let value = |flag: &str| {
            let index = args.iter().position(|arg| arg == flag).unwrap();
            args[index + 1].clone()
        };
        assert_eq!(value("--base"), "main");
        assert_eq!(value("--head"), "feat");
        assert_eq!(value("--title"), "Title");
        assert_eq!(value("--body"), "", "a blank body must not make gh prompt");
    }

    #[test]
    fn an_empty_field_names_the_text_key_that_stops_the_request() {
        assert_eq!(request().missing(), None);
        for (field, key) in [
            ("base", "git.pr.error.base_required"),
            ("head", "git.pr.error.head_required"),
            ("title", "git.pr.error.title_required"),
        ] {
            let mut request = request();
            match field {
                "base" => request.base = "   ".into(),
                "head" => request.head = String::new(),
                _ => request.title = "  ".into(),
            }
            assert_eq!(request.missing(), Some(key), "{field}");
        }
    }

    #[test]
    fn github_remotes_are_read_in_https_and_ssh_forms() {
        let want = Some(("owner".to_string(), "repo".to_string()));
        for url in [
            "https://github.com/owner/repo.git",
            "https://github.com/owner/repo",
            "https://github.com/owner/repo/",
            "git@github.com:owner/repo.git",
            "ssh://git@github.com/owner/repo.git",
        ] {
            assert_eq!(github_repo(url), want, "{url}");
        }
        assert_eq!(github_repo("https://gitlab.com/owner/repo.git"), None);
        assert_eq!(github_repo("git@bitbucket.org:owner/repo.git"), None);
        assert_eq!(github_repo("https://github.com/owner"), None);
    }

    #[test]
    fn the_printed_pull_request_url_is_found_in_ghs_output() {
        assert_eq!(
            parse_pr_url("https://github.com/owner/repo/pull/42\n").as_deref(),
            Some("https://github.com/owner/repo/pull/42")
        );
        assert_eq!(
            parse_pr_url("Creating pull request...\nhttps://github.com/owner/repo/pull/7")
                .as_deref(),
            Some("https://github.com/owner/repo/pull/7")
        );
        assert_eq!(
            parse_pr_url("\x1b[0;32mhttps://github.com/owner/repo/pull/9\x1b[0m").as_deref(),
            None,
            "an ANSI escape glued to the URL is not a URL"
        );
        // Not pull request links.
        assert_eq!(
            parse_pr_url("https://github.com/owner/repo/issues/42\n"),
            None
        );
        assert_eq!(
            parse_pr_url("https://gitlab.com/owner/repo/pull/42\n"),
            None
        );
        assert_eq!(
            parse_pr_url("https://github.com/owner/repo/pull/abc\n"),
            None
        );
        assert_eq!(parse_pr_url(""), None);
    }

    #[test]
    fn gh_failures_are_mapped_to_the_reasons_the_pane_explains() {
        for (raw, want) in [
            (
                "To get started with GitHub CLI, please run:  gh auth login",
                PrFailure::NotSignedIn,
            ),
            (
                "You are not logged into any GitHub hosts. Run gh auth login to authenticate.",
                PrFailure::NotSignedIn,
            ),
            (
                "pull request create failed: GraphQL: A pull request for branch \"feat\" into branch \"main\" already exists",
                PrFailure::AlreadyExists,
            ),
            (
                "pull request create failed: GraphQL: No commits between main and feat",
                PrFailure::NoCommits,
            ),
            (
                "none of the git remotes configured for this repository point to a known GitHub host",
                PrFailure::NoRemote,
            ),
            (
                "head branch \"feat\" does not exist on remote",
                PrFailure::NotPushed,
            ),
        ] {
            assert_eq!(PrFailure::detect(raw), Some(want), "{raw}");
        }
        assert_eq!(PrFailure::detect("something else went wrong"), None);
    }

    #[test]
    fn error_text_speaks_the_panes_words_or_shows_ghs_own() {
        for language in ["en", "es"] {
            let text = text_in(language);
            let mapped = error_text(
                "You are not logged into any GitHub hosts. Run gh auth login to authenticate.",
                &text,
            );
            assert_eq!(mapped, text(PrFailure::NotSignedIn.label_key()));
            assert!(!mapped.is_empty() && !mapped.contains('{'), "{mapped}");

            let raw = error_text("  something else went wrong  \n", &text);
            assert_eq!(raw, "something else went wrong");
            let empty = error_text("\n", &text);
            assert_eq!(empty, text("git.pr.error.failed"));
            assert!(!empty.is_empty() && !empty.contains('{'), "{empty}");
        }
    }

    #[test]
    fn every_pr_failure_key_exists_in_both_languages() {
        let catalog = Catalog::builtin();
        for failure in [
            PrFailure::NotSignedIn,
            PrFailure::AlreadyExists,
            PrFailure::NoCommits,
            PrFailure::NoRemote,
            PrFailure::NotPushed,
        ] {
            for language in ["en", "es"] {
                let key = failure.label_key();
                let text = catalog.lookup(language, key);
                assert!(text.is_some_and(|t| !t.is_empty()), "{language}: {key}");
            }
        }
        for key in [
            "git.pr.confirm.title",
            "git.pr.confirm.why",
            "git.pr.confirm.ok",
            "git.pr.error.base_required",
            "git.pr.error.head_required",
            "git.pr.error.title_required",
            "git.pr.error.failed",
        ] {
            for language in ["en", "es"] {
                let text = catalog.lookup(language, key);
                assert!(text.is_some_and(|t| !t.is_empty()), "{language}: {key}");
            }
        }
    }

    #[test]
    fn the_default_title_prefers_the_last_commit_summary_and_falls_back_to_the_branch() {
        assert_eq!(
            default_title("feat/x", Some("Add pull requests")),
            "Add pull requests"
        );
        assert_eq!(default_title("feat/x", Some("   ")), "feat/x");
        assert_eq!(default_title(" feat/x ", None), "feat/x");
    }

    #[test]
    fn the_default_base_is_the_remote_head_then_main_or_master_then_another_branch() {
        let branches =
            |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };
        assert_eq!(
            default_base(Some("develop"), &branches(&["main", "develop"]), "feat"),
            "develop"
        );
        assert_eq!(
            default_base(None, &branches(&["feat", "main", "master"]), "feat"),
            "main"
        );
        assert_eq!(
            default_base(None, &branches(&["feat", "master"]), "feat"),
            "master"
        );
        assert_eq!(
            default_base(None, &branches(&["feat", "trunk"]), "feat"),
            "trunk"
        );
        assert_eq!(default_base(None, &branches(&["feat"]), "feat"), "main");
        assert_eq!(default_base(Some("  "), &branches(&[]), "feat"), "main");
    }

    #[test]
    fn the_confirmation_names_both_branches_and_the_repository() {
        let repo = ("owner".to_string(), "repo".to_string());
        for language in ["en", "es"] {
            let confirm = confirmation("main", "feat/quick-look", Some(&repo), &text_in(language));
            assert!(confirm.title.contains("main"), "{}", confirm.title);
            assert!(
                confirm.title.contains("feat/quick-look"),
                "{}",
                confirm.title
            );
            assert!(
                confirm.description.contains("owner/repo"),
                "{}",
                confirm.description
            );
            assert!(
                confirm.description.contains("feat/quick-look"),
                "{}",
                confirm.description
            );
            assert!(!confirm.title.contains('{'), "{}", confirm.title);
            assert!(
                !confirm.description.contains('{'),
                "{}",
                confirm.description
            );
            assert!(
                !confirm.ok.is_empty() && !confirm.ok.contains('{'),
                "{}",
                confirm.ok
            );
        }
        let unnamed = confirmation("main", "feat", None, &text_in("en"));
        assert!(
            unnamed.description.contains("GitHub"),
            "{}",
            unnamed.description
        );
        assert!(
            !unnamed.description.contains('{'),
            "{}",
            unnamed.description
        );
    }
}
