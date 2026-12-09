//! Read public release notes, independently of the agent and update checks.

use std::io::Read as _;
use std::time::Duration;

use serde_json::Value;

const LIMIT: usize = 10;
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_NOTE_CHARS: usize = 8_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::features::settings) enum Project {
    #[default]
    Desktop,
    Shell,
    Pi,
    Engram,
}

impl Project {
    pub const ALL: [Self; 4] = [Self::Desktop, Self::Shell, Self::Pi, Self::Engram];
    pub const REPORTS: [Self; 3] = [Self::Desktop, Self::Shell, Self::Pi];

    /// The project's name, as its own repository writes it: a product name, so
    /// it is not translated.
    pub fn name(self) -> &'static str {
        match self {
            Self::Desktop => "Desktop",
            Self::Shell => "Gentle Shell",
            Self::Pi => "Pi",
            Self::Engram => "Engram",
        }
    }

    fn repo(self) -> &'static str {
        match self {
            Self::Desktop => "Gentleman-Programming/gentle-shell-gpui",
            Self::Shell => "Gentleman-Programming/gentle-shell",
            Self::Pi => "earendil-works/pi",
            Self::Engram => "Gentleman-Programming/engram",
        }
    }

    pub fn notes_url(self) -> String {
        if self == Self::Pi {
            format!(
                "https://github.com/{}/blob/main/packages/coding-agent/CHANGELOG.md",
                self.repo()
            )
        } else {
            format!("https://github.com/{}/releases", self.repo())
        }
    }

    pub fn issues_url(self) -> String {
        format!("https://github.com/{}/issues/new/choose", self.repo())
    }

    fn api_url(self) -> String {
        if self == Self::Pi {
            format!(
                "https://raw.githubusercontent.com/{}/main/packages/coding-agent/CHANGELOG.md",
                self.repo()
            )
        } else {
            format!(
                "https://api.github.com/repos/{}/releases?per_page=15",
                self.repo()
            )
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::features::settings) struct Note {
    pub title: String,
    pub date: String,
    pub body: String,
}

/// The words a fetch reports in. The fetch runs on the background executor,
/// where `language::text` has no app to ask, so the page resolves them first.
#[derive(Default)]
pub(in crate::features::settings) struct Texts {
    /// A release list that is not a JSON array.
    pub invalid: String,
    /// The same, with the parser's own message after it.
    pub invalid_with: String,
    /// Next to a release that is not final.
    pub prerelease: String,
    /// Replaces the notes the app does not keep, with the rest at the source.
    pub shortened: String,
    pub fetch_failed: String,
    pub read_failed: String,
    pub too_big: String,
}

impl Texts {
    pub(in crate::features::settings) fn of(cx: &gpui_kit::App) -> Self {
        let text = |key| crate::shared::language::text(cx, key);
        Self {
            invalid: text("settings.updates.notes.invalid"),
            invalid_with: text("settings.updates.notes.invalid_with"),
            prerelease: text("settings.updates.notes.prerelease"),
            shortened: text("settings.updates.notes.shortened"),
            fetch_failed: text("settings.updates.notes.fetch_failed"),
            read_failed: text("settings.updates.notes.read_failed"),
            too_big: text("settings.updates.notes.too_big"),
        }
    }
}

fn bounded(text: &str, texts: &Texts) -> String {
    let mut chars = text.chars();
    let mut body: String = chars.by_ref().take(MAX_NOTE_CHARS).collect();
    if chars.next().is_some() {
        body.push_str(&texts.shortened);
    }
    body
}

fn parse_releases(text: &str, texts: &Texts) -> Result<Vec<Note>, String> {
    let json: Value =
        serde_json::from_str(text).map_err(|e| format!("{} {e}", texts.invalid_with))?;
    let releases = json.as_array().ok_or_else(|| texts.invalid.clone())?;
    Ok(releases
        .iter()
        .filter(|r| r["draft"].as_bool() != Some(true))
        .filter_map(|r| {
            let tag = r["tag_name"].as_str()?;
            let name = r["name"].as_str().filter(|s| !s.is_empty()).unwrap_or(tag);
            let title = if name == tag {
                tag.to_string()
            } else {
                format!("{tag} · {name}")
            };
            let title = if r["prerelease"].as_bool() == Some(true) {
                format!("{title} ({})", texts.prerelease)
            } else {
                title
            };
            Some(Note {
                title,
                date: r["published_at"]
                    .as_str()
                    .and_then(|s| s.split('T').next())
                    .unwrap_or_default()
                    .to_string(),
                body: bounded(r["body"].as_str().unwrap_or_default(), texts),
            })
        })
        .take(LIMIT)
        .collect())
}

fn parse_pi(text: &str, texts: &Texts) -> Vec<Note> {
    let mut notes = Vec::new();
    for part in text.split("\n## ").skip(1).take(LIMIT) {
        let (heading, body) = part.split_once('\n').unwrap_or((part, ""));
        let (title, date) = heading.split_once(" - ").unwrap_or((heading, ""));
        notes.push(Note {
            title: title
                .trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_string(),
            date: date.trim().to_string(),
            body: bounded(body.trim(), texts),
        });
    }
    notes
}

pub(in crate::features::settings) fn fetch(
    project: Project,
    texts: &Texts,
) -> Result<Vec<Note>, String> {
    let agent: ureq::Agent = crate::shared::http::config()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let url = project.api_url();
    let mut response = agent
        .get(&url)
        .header("User-Agent", concat!("nova/", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(|e| format!("{} {e}", texts.fetch_failed))?;
    let mut body = String::new();
    let count = response
        .body_mut()
        .as_reader()
        .take(MAX_BYTES + 1)
        .read_to_string(&mut body)
        .map_err(|e| format!("{} {e}", texts.read_failed))?;
    if count as u64 > MAX_BYTES {
        return Err(texts.too_big.clone());
    }
    if project == Project::Pi {
        Ok(parse_pi(&body, texts))
    } else {
        parse_releases(&body, texts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releases_preserve_version_and_date_but_hide_drafts() {
        let texts = Texts::default();
        let notes = parse_releases(
            r#"[
            {"tag_name":"v1","name":"First","published_at":"2026-01-01T00:00:00Z","body":"Changes"},
            {"tag_name":"draft","draft":true}
        ]"#,
            &texts,
        )
        .unwrap();
        assert_eq!(
            notes,
            [Note {
                title: "v1 · First".into(),
                date: "2026-01-01".into(),
                body: "Changes".into(),
            }]
        );
        assert!(parse_releases("{}", &texts).is_err());
    }

    #[test]
    fn pi_changelog_splits_versions_not_subheadings() {
        let notes = parse_pi(
            "# Changelog\n\n## [Unreleased]\n\n### Added\n\n- feature\n\n## [1.0] - 2026-01-01\n\n- fix",
            &Texts::default(),
        );
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].title, "Unreleased");
        assert_eq!(notes[1].date, "2026-01-01");
        assert!(notes[0].body.contains("### Added"));
        assert!(notes[1].body.contains("- fix"));
    }
}
