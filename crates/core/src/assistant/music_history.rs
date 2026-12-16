//! The assistant's own music history: a bounded JSONL file of every track it
//! put, what happened to it and any explicit feedback, plus the compact
//! Spanish taste note the model reads in later rounds. A track recorded as
//! `Played` or `Replaced` counts as played for the taste note and feedback.
//!
//! Unlike the rest of `assistant`, this module touches the filesystem: the
//! caller hands it a path and [`load`], [`append`] and [`record_feedback`]
//! read and rewrite that one file. Reads tolerate a missing file and skip
//! malformed lines; writes replace the file through a private temp file and
//! rename, so a crash mid-write leaves the previous history instead of a
//! truncated one.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

/// How many entries the history keeps. One entry is a short JSONL line (well
/// under 300 bytes), so 200 is a file of a few tens of KB: small enough to
/// rewrite atomically on every play or feedback, and long enough to cover
/// months of listening for the last-ten list and the artist tallies.
pub const MAX_ENTRIES: usize = 200;

/// How many recent played tracks [`taste_note`] lists.
const RECENT_TRACKS: usize = 10;

/// What happened to a track after the assistant put it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Played,
    Replaced,
    Stopped,
    Advanced,
    Failed,
}

/// What the user explicitly said about a track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Feedback {
    Liked,
    Disliked,
}

/// One line of the history file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MusicEntry {
    /// Unix seconds, the convention [`super::clock_note`] already uses.
    pub timestamp: i64,
    /// The query or playlist URL the model asked for.
    pub source: String,
    /// The resolved track title; empty when it could not be resolved.
    pub title: String,
    pub outcome: Outcome,
    /// Explicit feedback, when the user expressed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feedback: Option<Feedback>,
}

/// Read every valid entry of `path`, oldest first. A missing file or an
/// unreadable one is an empty history, and malformed lines are skipped.
pub fn load(path: &Path) -> Vec<MusicEntry> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    raw.lines()
        .filter_map(|line| serde_json::from_str::<MusicEntry>(line.trim()).ok())
        .collect()
}

/// Append `entry` to the history of `path`, trimming older entries so the
/// file keeps at most [`MAX_ENTRIES`]. Missing parent directories are
/// created and the file is replaced atomically.
pub fn append(path: &Path, entry: &MusicEntry) -> std::io::Result<()> {
    let mut entries = load(path);
    entries.push(entry.clone());
    write_entries(path, &entries)
}

/// Attach `feedback` to the best-matching recent played entry (`Played` or
/// `Replaced`): the last such entry whose title matches `matcher`, or the last
/// such entry when `matcher` is `None`, blank or matches no title. Does nothing
/// (and creates no file) when there is no played entry to mark.
pub fn record_feedback(
    path: &Path,
    matcher: Option<&str>,
    feedback: Feedback,
) -> std::io::Result<()> {
    let mut entries = load(path);
    let wanted = matcher.map(str::trim).filter(|title| !title.is_empty());
    let by_title = wanted.and_then(|title| {
        entries.iter().rposition(|entry| {
            matches!(entry.outcome, Outcome::Played | Outcome::Replaced)
                && entry.title.trim() == title
        })
    });
    let index = by_title.or_else(|| {
        entries
            .iter()
            .rposition(|entry| matches!(entry.outcome, Outcome::Played | Outcome::Replaced))
    });
    let Some(index) = index else {
        return Ok(());
    };
    entries[index].feedback = Some(feedback);
    write_entries(path, &entries)
}

/// The compact Spanish taste block the model reads: the last ~10 played
/// tracks (`Played` or `Replaced`) with their feedback marks, and like/dislike
/// tallies per artist-derived keyword. Empty history (or no played/fedback
/// entries) yields an empty string.
pub fn taste_note(entries: &[MusicEntry]) -> String {
    let mut sections = Vec::new();

    let played: Vec<&MusicEntry> = entries
        .iter()
        .filter(|entry| {
            matches!(entry.outcome, Outcome::Played | Outcome::Replaced)
                && !entry.title.trim().is_empty()
        })
        .collect();
    if !played.is_empty() {
        let start = played.len().saturating_sub(RECENT_TRACKS);
        let mut section =
            String::from("Música reciente que puse (de la más vieja a la más reciente):");
        for entry in &played[start..] {
            section.push_str("\n- ");
            section.push_str(entry.title.trim());
            match entry.feedback {
                Some(Feedback::Liked) => section.push_str(" (me gusta)"),
                Some(Feedback::Disliked) => section.push_str(" (no me gusta)"),
                None => {}
            }
        }
        sections.push(section);
    }

    let mut tallies: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    for entry in entries {
        let Some(feedback) = entry.feedback else {
            continue;
        };
        let Some(key) = artist_key(&entry.title) else {
            continue;
        };
        let tally = tallies.entry(key).or_default();
        match feedback {
            Feedback::Liked => tally.0 += 1,
            Feedback::Disliked => tally.1 += 1,
        }
    }
    if !tallies.is_empty() {
        let mut section = String::from("Gustos por artista (según el título antes de « - »):");
        for (key, (likes, dislikes)) in tallies {
            section.push_str(&format!(
                "\n- {key}: {likes} me gusta, {dislikes} no me gusta"
            ));
        }
        sections.push(section);
    }

    sections.join("\n")
}

/// Artist-derived key for the taste tallies: YouTube titles commonly put the
/// artist before `" - "` (`"Daft Punk - One More Time"`), so this takes the
/// first segment before that separator, trimmed and lowercased so the same
/// artist groups together. A title without the separator contributes no key
/// rather than guessing an artist from the whole song title.
fn artist_key(title: &str) -> Option<String> {
    let (artist, _) = title.split_once(" - ")?;
    let artist = artist.trim().to_lowercase();
    (!artist.is_empty()).then_some(artist)
}

/// Rewrite `path` with the newest [`MAX_ENTRIES`] entries of `entries`, one
/// JSON line each. The write goes to a private temp file in the same
/// directory, syncs it, then renames over `path` (the precedent in
/// `crates/app/src/features/alerts/policy.rs`): a crash mid-write leaves the
/// previous history rather than a truncated one.
fn write_entries(path: &Path, entries: &[MusicEntry]) -> std::io::Result<()> {
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;

    let start = entries.len().saturating_sub(MAX_ENTRIES);
    let mut body = String::new();
    for entry in &entries[start..] {
        let line = serde_json::to_string(entry)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        body.push_str(&line);
        body.push('\n');
    }

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let stem = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("music-history");
    let temp = dir.join(format!(".{stem}.{}-{nanos}-{seq}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = (|| {
        use std::io::Write as _;
        let mut file = options.open(&temp)?;
        file.write_all(body.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::json;

    use super::*;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(tag: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "gentle-music-history-{tag}-{}-{nanos}-{seq}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn entry(timestamp: i64, source: &str, title: &str, outcome: Outcome) -> MusicEntry {
        MusicEntry {
            timestamp,
            source: source.into(),
            title: title.into(),
            outcome,
            feedback: None,
        }
    }

    #[test]
    fn a_full_entry_round_trips_through_the_jsonl_file() {
        let dir = TestDir::new("roundtrip");
        let path = dir.path().join("music.jsonl");
        let full = MusicEntry {
            timestamp: 1_797_186_600,
            source: "daft punk".into(),
            title: "Daft Punk - One More Time".into(),
            outcome: Outcome::Played,
            feedback: Some(Feedback::Liked),
        };
        let bare = entry(
            1_797_186_660,
            "https://example.test/playlist",
            "",
            Outcome::Failed,
        );
        append(&path, &full).unwrap();
        append(&path, &bare).unwrap();

        let raw = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = raw.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(lines[0]).unwrap(),
            json!({
                "timestamp": 1_797_186_600,
                "source": "daft punk",
                "title": "Daft Punk - One More Time",
                "outcome": "played",
                "feedback": "liked",
            })
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(lines[1]).unwrap(),
            json!({
                "timestamp": 1_797_186_660,
                "source": "https://example.test/playlist",
                "title": "",
                "outcome": "failed",
            }),
            "no feedback key when none was expressed"
        );
        assert_eq!(load(&path), vec![full, bare]);
    }

    #[test]
    fn load_skips_malformed_lines_and_treats_a_missing_file_as_empty() {
        let dir = TestDir::new("load");
        let path = dir.path().join("music.jsonl");
        assert_eq!(load(&path), Vec::<MusicEntry>::new());

        let first = entry(10, "q1", "Artist - Song", Outcome::Played);
        let second = entry(20, "q2", "Other - Track", Outcome::Failed);
        let raw = format!(
            "{}\n\nnot json\n{{\"timestamp\":\"oops\"}}\n{}\n{}\n",
            serde_json::to_string(&first).unwrap(),
            r#"{"timestamp":30,"source":"q","title":"","outcome":"bogus"}"#,
            serde_json::to_string(&second).unwrap(),
        );
        std::fs::write(&path, raw).unwrap();
        assert_eq!(load(&path), vec![first, second]);
    }

    #[test]
    fn append_trims_the_file_to_the_most_recent_entries() {
        let dir = TestDir::new("trim");
        let path = dir.path().join("music.jsonl");
        let existing: Vec<MusicEntry> = (0..MAX_ENTRIES as i64 + 5)
            .map(|i| entry(i, "q", &format!("Artist - Track {i}"), Outcome::Played))
            .collect();
        let raw: String = existing
            .iter()
            .map(|e| format!("{}\n", serde_json::to_string(e).unwrap()))
            .collect();
        std::fs::write(&path, raw).unwrap();

        let newest = entry(999, "q", "Artist - Final", Outcome::Played);
        append(&path, &newest).unwrap();

        let loaded = load(&path);
        assert_eq!(loaded.len(), MAX_ENTRIES);
        assert_eq!(loaded[0].timestamp, 6, "oldest entries were dropped first");
        assert_eq!(loaded.last(), Some(&newest));
        assert!(
            std::fs::read_to_string(&path).unwrap().lines().count() == MAX_ENTRIES,
            "the file itself is trimmed, not just the returned slice"
        );
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "no temp file is left behind"
        );
    }

    #[test]
    fn record_feedback_marks_the_last_played_entry_with_the_matching_title() {
        let dir = TestDir::new("feedback-title");
        let path = dir.path().join("music.jsonl");
        let entries = [
            entry(1, "q", "Artist - First", Outcome::Played),
            entry(2, "q", "Artist - Second", Outcome::Played),
            entry(3, "q", "Artist - Last", Outcome::Played),
        ];
        for e in &entries {
            append(&path, e).unwrap();
        }

        record_feedback(&path, Some("Artist - First"), Feedback::Disliked).unwrap();

        let loaded = load(&path);
        assert_eq!(loaded.len(), 3);
        assert_eq!(loaded[0].feedback, Some(Feedback::Disliked));
        assert_eq!(loaded[1].feedback, None);
        assert_eq!(loaded[2].feedback, None);
    }

    #[test]
    fn record_feedback_falls_back_to_the_last_played_entry() {
        let dir = TestDir::new("feedback-fallback");
        let path = dir.path().join("music.jsonl");
        for e in [
            entry(1, "q", "A - One", Outcome::Played),
            entry(2, "q", "B - Two", Outcome::Played),
            entry(3, "q", "B - Two", Outcome::Stopped),
        ] {
            append(&path, &e).unwrap();
        }

        record_feedback(&path, Some("Unknown - Track"), Feedback::Liked).unwrap();
        let loaded = load(&path);
        assert_eq!(
            loaded[1].feedback,
            Some(Feedback::Liked),
            "last Played, not the Stopped line"
        );
        assert_eq!(loaded[0].feedback, None);
        assert_eq!(loaded[2].feedback, None);

        record_feedback(&path, None, Feedback::Disliked).unwrap();
        let loaded = load(&path);
        assert_eq!(loaded[1].feedback, Some(Feedback::Disliked));
    }

    #[test]
    fn record_feedback_prefers_the_newest_played_or_replaced_entry() {
        let dir = TestDir::new("feedback-replaced");
        let path = dir.path().join("music.jsonl");
        for e in [
            entry(1, "q", "Artist - Older", Outcome::Played),
            entry(2, "q", "Artist - Newer", Outcome::Replaced),
            entry(3, "q", "Artist - Newer", Outcome::Stopped),
        ] {
            append(&path, &e).unwrap();
        }

        record_feedback(&path, None, Feedback::Disliked).unwrap();
        let loaded = load(&path);
        assert_eq!(loaded[0].feedback, None);
        assert_eq!(
            loaded[1].feedback,
            Some(Feedback::Disliked),
            "last Played/Replaced, not the older Played or the Stopped line"
        );
        assert_eq!(loaded[2].feedback, None);

        record_feedback(&path, Some("Artist - Newer"), Feedback::Liked).unwrap();
        let loaded = load(&path);
        assert_eq!(loaded[0].feedback, None);
        assert_eq!(loaded[1].feedback, Some(Feedback::Liked));
    }

    #[test]
    fn record_feedback_does_nothing_on_an_empty_history() {
        let dir = TestDir::new("feedback-empty");
        let path = dir.path().join("music.jsonl");

        record_feedback(&path, Some("Artist - Song"), Feedback::Liked).unwrap();
        record_feedback(&path, None, Feedback::Disliked).unwrap();
        assert_eq!(load(&path), Vec::<MusicEntry>::new());
        assert!(
            !path.exists(),
            "feedback on nothing creates no history file"
        );

        let failed = entry(1, "q", "", Outcome::Failed);
        append(&path, &failed).unwrap();
        record_feedback(&path, None, Feedback::Liked).unwrap();
        assert_eq!(
            load(&path),
            vec![failed],
            "no Played entry means nothing to mark"
        );
    }

    #[test]
    fn taste_note_lists_recent_played_tracks_with_marks_and_artist_tallies() {
        let entries = vec![
            MusicEntry {
                timestamp: 1,
                source: "q".into(),
                title: "Daft Punk - One More Time".into(),
                outcome: Outcome::Played,
                feedback: Some(Feedback::Liked),
            },
            MusicEntry {
                timestamp: 2,
                source: "q".into(),
                title: "Daft Punk - Around the World".into(),
                outcome: Outcome::Played,
                feedback: Some(Feedback::Disliked),
            },
            MusicEntry {
                timestamp: 3,
                source: "q".into(),
                title: "Soda Stereo - De Música Ligera".into(),
                outcome: Outcome::Played,
                feedback: None,
            },
            MusicEntry {
                timestamp: 4,
                source: "q".into(),
                title: String::new(),
                outcome: Outcome::Failed,
                feedback: None,
            },
            MusicEntry {
                timestamp: 5,
                source: "q".into(),
                title: "Soda Stereo - Persiana Americana".into(),
                outcome: Outcome::Played,
                feedback: Some(Feedback::Liked),
            },
        ];
        assert_eq!(
            taste_note(&entries),
            "Música reciente que puse (de la más vieja a la más reciente):\n\
             - Daft Punk - One More Time (me gusta)\n\
             - Daft Punk - Around the World (no me gusta)\n\
             - Soda Stereo - De Música Ligera\n\
             - Soda Stereo - Persiana Americana (me gusta)\n\
             Gustos por artista (según el título antes de « - »):\n\
             - daft punk: 1 me gusta, 1 no me gusta\n\
             - soda stereo: 1 me gusta, 0 no me gusta"
        );
    }

    #[test]
    fn taste_note_counts_replaced_tracks_as_recently_played_and_in_artist_tallies() {
        let entries = vec![
            MusicEntry {
                timestamp: 1,
                source: "q".into(),
                title: "Daft Punk - One More Time".into(),
                outcome: Outcome::Played,
                feedback: Some(Feedback::Liked),
            },
            MusicEntry {
                timestamp: 2,
                source: "q".into(),
                title: "Daft Punk - Around the World".into(),
                outcome: Outcome::Replaced,
                feedback: Some(Feedback::Disliked),
            },
        ];
        assert_eq!(
            taste_note(&entries),
            "Música reciente que puse (de la más vieja a la más reciente):\n\
             - Daft Punk - One More Time (me gusta)\n\
             - Daft Punk - Around the World (no me gusta)\n\
             Gustos por artista (según el título antes de « - »):\n\
             - daft punk: 1 me gusta, 1 no me gusta"
        );
    }

    #[test]
    fn taste_note_is_empty_for_an_empty_history() {
        assert_eq!(taste_note(&[]), "");
        let failed = entry(1, "q", "", Outcome::Failed);
        assert_eq!(
            taste_note(&[failed]),
            "",
            "failed entries carry no track or taste to report"
        );
    }

    #[test]
    fn taste_note_keeps_only_the_ten_most_recent_played_tracks() {
        let entries: Vec<MusicEntry> = (0..12)
            .map(|i| entry(i, "q", &format!("Artist - Track {i}"), Outcome::Played))
            .collect();
        let note = taste_note(&entries);
        assert!(!note.contains("Track 0\n"));
        assert!(!note.contains("Track 1\n"));
        assert!(note.contains("- Artist - Track 2\n"));
        assert!(note.contains("- Artist - Track 11"));
        assert_eq!(
            note.lines()
                .filter(|line| line.starts_with("- Artist - Track"))
                .count(),
            10
        );
        assert!(
            !note.contains("Gustos por artista"),
            "no feedback means no artist tallies"
        );
    }
}
