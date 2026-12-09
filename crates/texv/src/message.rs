use std::fmt::Write as _;

use anyhow::{Result, bail, ensure};

/// Maximum characters kept on a generated subject or bullet.
pub(crate) const MAX_LINE_CHARS: usize = 100;

/// Subjects listed before the remainder is collapsed into one line.
pub(crate) const MAX_LISTED_COMMITS: usize = 20;

const RECORD_SEPARATOR: char = '\u{1e}';
const FIELD_SEPARATOR: char = '\u{1f}';

/// One workspace commit that changed the subtree prefix.
///
/// `git log -z --format=%x1e%H%x1f%P%x1f%s%x1f%an%x1f%ae%x1f%aI` produces the
/// records [`parse_commit_log`] reads. The separators are ASCII record and
/// unit separators so subjects can contain ordinary punctuation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HistoryCommit {
    pub(crate) id: String,
    pub(crate) parents: Vec<String>,
    pub(crate) subject: String,
    pub(crate) author_name: String,
    pub(crate) author_email: String,
    pub(crate) author_date: String,
}

/// Author identity applied to the Overleaf commit.
///
/// `date` is set only when a single workspace commit supplies it. Several
/// commits by one author keep the name and email and use the current time.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Authorship {
    pub(crate) name: String,
    pub(crate) email: String,
    pub(crate) date: Option<String>,
}

pub(crate) fn is_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn parse_commit_log(raw: &str) -> Result<Vec<HistoryCommit>> {
    let mut commits = Vec::new();
    for record in raw.split('\0') {
        let record = record.trim_matches(['\n', '\r']);
        if record.is_empty() {
            continue;
        }
        let Some(record) = record.strip_prefix(RECORD_SEPARATOR) else {
            bail!("could not read commits for the subtree");
        };
        let mut fields = record.split(FIELD_SEPARATOR);
        let Some(id) = fields.next() else {
            bail!("could not read commits for the subtree");
        };
        let Some(parents) = fields.next() else {
            bail!("could not read commits for the subtree");
        };
        let Some(subject) = fields.next() else {
            bail!("could not read commits for the subtree");
        };
        let Some(author_name) = fields.next() else {
            bail!("could not read commits for the subtree");
        };
        let Some(author_email) = fields.next() else {
            bail!("could not read commits for the subtree");
        };
        let Some(author_date) = fields.next() else {
            bail!("could not read commits for the subtree");
        };
        if fields.next().is_some() {
            bail!("could not read commits for the subtree");
        }
        ensure!(is_oid(id), "could not read commits for the subtree");
        let parents: Vec<String> = parents.split_whitespace().map(str::to_owned).collect();
        ensure!(
            parents.iter().all(|parent| is_oid(parent)),
            "could not read commits for the subtree"
        );
        commits.push(HistoryCommit {
            id: id.to_owned(),
            parents,
            subject: subject.to_owned(),
            author_name: author_name.to_owned(),
            author_email: author_email.to_owned(),
            author_date: author_date.to_owned(),
        });
    }
    Ok(commits)
}

pub(crate) fn normalize_explicit(message: &str) -> Result<String> {
    ensure!(
        !message.contains('\0'),
        "commit message must not contain NUL"
    );
    let normalized = message.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.trim();
    ensure!(!trimmed.is_empty(), "commit message must not be empty");
    Ok(trimmed.to_owned())
}

/// Message body before the `texv-source` trailer.
///
/// One attributed commit keeps its subject. Several commits get a summary
/// subject and a bullet list, both bounded so a long history cannot produce
/// an unbounded Overleaf message.
pub(crate) fn generated_message(commits: &[HistoryCommit], prefix: &str) -> String {
    match commits {
        [] => truncate_line(&format!("chore: sync {prefix} from workspace")),
        [commit] => truncate_line(&normalize_subject(&commit.subject)),
        commits => {
            let mut message =
                truncate_line(&format!("chore: sync {prefix} ({} commits)", commits.len()));
            message.push('\n');
            let listed = commits.len().min(MAX_LISTED_COMMITS);
            for commit in &commits[..listed] {
                message.push('\n');
                message.push_str(&truncate_line(&format!(
                    "- {}",
                    normalize_subject(&commit.subject)
                )));
            }
            if commits.len() > listed {
                let remaining = commits.len() - listed;
                let _ = write!(message, "\n- ... and {remaining} more");
            }
            message
        }
    }
}

pub(crate) fn select_author(commits: &[HistoryCommit]) -> Option<Authorship> {
    let first = commits.first()?;
    if !valid_identity(&first.author_name, &first.author_email) {
        return None;
    }
    if commits.iter().any(|commit| {
        commit.author_name != first.author_name || commit.author_email != first.author_email
    }) {
        return None;
    }
    let date = (commits.len() == 1 && valid_author_date(&first.author_date))
        .then(|| first.author_date.clone());
    Some(Authorship {
        name: first.author_name.clone(),
        email: first.author_email.clone(),
        date,
    })
}

pub(crate) fn pull_message(prefix: &str, target: &str) -> String {
    truncate_line(&format!(
        "chore: merge {} from {}",
        one_line(prefix),
        remote_label(target)
    ))
}

pub(crate) fn record_message(prefix: &str, target: &str) -> String {
    truncate_line(&format!(
        "chore: record sync of {} to {}",
        one_line(prefix),
        remote_label(target)
    ))
}

pub(crate) fn remote_label(target: &str) -> String {
    if let Some(id) = target.strip_prefix("https://git.overleaf.com/") {
        if !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return one_line(&format!("Overleaf {id}"));
        }
    }
    one_line(target)
}

/// Append `texv-source`, replacing an existing trailer in the last paragraph.
///
/// A single paragraph always stays the subject: a line such as `feat: ...`
/// is not absorbed into the trailer block. The token is lowercase so
/// `git interpret-trailers` recognizes it, and any earlier casing of the
/// same token is replaced.
pub(crate) fn append_source_trailer(message: &str, source: &str) -> String {
    let trailer = format!("texv-source: {source}");
    let trimmed = message.trim_end_matches(['\n', '\r', ' ', '\t']);
    let Some((body, block)) = split_last_paragraph(trimmed) else {
        return format!("{trimmed}\n\n{trailer}\n");
    };
    if !is_trailer_block(block) {
        return format!("{trimmed}\n\n{trailer}\n");
    }
    let mut lines = Vec::new();
    for line in block.split('\n') {
        if line.is_empty() || is_source_trailer(line) {
            continue;
        }
        lines.push(line.to_owned());
    }
    lines.push(trailer);
    format!("{body}\n\n{}\n", lines.join("\n"))
}

fn split_last_paragraph(message: &str) -> Option<(&str, &str)> {
    let index = message.rfind("\n\n")?;
    let body = message[..index].trim_end_matches(['\n', '\r', ' ', '\t']);
    let block = message[index + 2..].trim_matches(['\n', '\r']);
    if body.is_empty() || block.is_empty() {
        None
    } else {
        Some((body, block))
    }
}

fn is_trailer_block(block: &str) -> bool {
    let mut saw_trailer = false;
    for line in block.split('\n') {
        if line.is_empty() || !is_trailer_line(line) {
            return false;
        }
        saw_trailer = true;
    }
    saw_trailer
}

fn is_source_trailer(line: &str) -> bool {
    let Some((token, rest)) = line.split_once(':') else {
        return false;
    };
    token.eq_ignore_ascii_case("texv-source") && rest.starts_with([' ', '\t'])
}

fn is_trailer_line(line: &str) -> bool {
    let Some((token, rest)) = line.split_once(':') else {
        return false;
    };
    !token.is_empty()
        && token
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
        && rest.starts_with([' ', '\t'])
}

fn normalize_subject(subject: &str) -> String {
    let mut normalized = String::with_capacity(subject.len());
    for ch in subject.chars() {
        if ch.is_control() {
            if !normalized.ends_with(' ') {
                normalized.push(' ');
            }
        } else {
            normalized.push(ch);
        }
    }
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        "(empty subject)".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn truncate_line(text: &str) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(MAX_LINE_CHARS).collect();
    if chars.next().is_none() {
        return head;
    }
    let keep = MAX_LINE_CHARS - 3;
    let mut shorter: String = text.chars().take(keep).collect();
    shorter.push_str("...");
    shorter
}

fn one_line(value: &str) -> String {
    value.replace(['\n', '\r'], " ")
}

fn valid_identity(name: &str, email: &str) -> bool {
    let ok = |value: &str| {
        !value.is_empty()
            && !value
                .chars()
                .any(|ch| ch.is_control() || ch == '<' || ch == '>')
    };
    ok(name) && ok(email)
}

fn valid_author_date(date: &str) -> bool {
    !date.is_empty()
        && date.len() <= 40
        && !date.chars().any(|ch| ch.is_control() || ch.is_whitespace())
}

#[cfg(test)]
mod tests {
    use super::{
        Authorship, HistoryCommit, MAX_LINE_CHARS, MAX_LISTED_COMMITS, append_source_trailer,
        generated_message, normalize_explicit, parse_commit_log, pull_message, record_message,
        select_author,
    };

    fn commit(subject: &str, name: &str, email: &str, date: &str) -> HistoryCommit {
        HistoryCommit {
            id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
            parents: vec!["bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned()],
            subject: subject.to_owned(),
            author_name: name.to_owned(),
            author_email: email.to_owned(),
            author_date: date.to_owned(),
        }
    }

    #[test]
    fn parses_nul_separated_commit_records() {
        let raw = "\u{1e}aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\u{1f}\
bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb \
cccccccccccccccccccccccccccccccccccccccc\u{1f}Add methods\u{1f}Ada\u{1f}\
ada@example.com\u{1f}2020-01-02T03:04:05+00:00\0\n";
        let commits = parse_commit_log(raw).unwrap();
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].subject, "Add methods");
        assert_eq!(commits[0].parents.len(), 2);
        assert_eq!(commits[0].author_name, "Ada");
        assert!(parse_commit_log("not a record").is_err());
        assert_eq!(parse_commit_log("").unwrap().as_slice(), []);
    }

    #[test]
    fn formats_zero_one_and_many_commits() {
        assert_eq!(
            generated_message(&[], "paper"),
            "chore: sync paper from workspace"
        );
        let one = commit(
            "Add methods",
            "Ada",
            "ada@example.com",
            "2020-01-02T03:04:05+00:00",
        );
        assert_eq!(
            generated_message(std::slice::from_ref(&one), "paper"),
            "Add methods"
        );

        let two = [
            one,
            commit(
                "Fix refs",
                "Ada",
                "ada@example.com",
                "2020-02-02T03:04:05+00:00",
            ),
        ];
        assert_eq!(
            generated_message(&two, "docs/my paper"),
            "chore: sync docs/my paper (2 commits)\n\n- Add methods\n- Fix refs"
        );
    }

    #[test]
    fn bounds_subjects_and_the_bullet_list() {
        let long = "A".repeat(MAX_LINE_CHARS + 25);
        let one = commit(&long, "Ada", "ada@example.com", "2020-01-02T03:04:05+00:00");
        let subject = generated_message(std::slice::from_ref(&one), "paper");
        assert_eq!(subject.chars().count(), MAX_LINE_CHARS);
        assert!(subject.ends_with("..."));
        assert!(!subject.contains(&long));

        let commits: Vec<_> = (0..MAX_LISTED_COMMITS + 5)
            .map(|index| {
                commit(
                    &format!("Change {index:02}"),
                    "Ada",
                    "ada@example.com",
                    "2020-01-02T03:04:05+00:00",
                )
            })
            .collect();
        let message = generated_message(&commits, "paper");
        assert!(message.starts_with(&format!(
            "chore: sync paper ({} commits)\n\n- Change 00\n",
            MAX_LISTED_COMMITS + 5
        )));
        assert!(message.contains("\n- Change 19\n"));
        assert!(!message.contains("Change 20"));
        assert!(message.ends_with("\n- ... and 5 more"));
        assert!(
            message
                .lines()
                .all(|line| line.chars().count() <= MAX_LINE_CHARS)
        );
    }

    #[test]
    fn normalizes_empty_subjects_and_explicit_messages() {
        let empty = commit(
            " \n\t",
            "Ada",
            "ada@example.com",
            "2020-01-02T03:04:05+00:00",
        );
        assert_eq!(generated_message(&[empty], "paper"), "(empty subject)");
        assert!(normalize_explicit("  ").is_err());
        assert!(normalize_explicit("ok\0").is_err());
        assert_eq!(
            normalize_explicit("  Publish notes\r\n\r\nBody  ").unwrap(),
            "Publish notes\n\nBody"
        );
    }

    #[test]
    fn selects_a_single_shared_author() {
        let ada = commit(
            "Add methods",
            "Ada",
            "ada@example.com",
            "2020-01-02T03:04:05+00:00",
        );
        let later = commit(
            "Fix refs",
            "Ada",
            "ada@example.com",
            "2020-06-01T00:00:00+00:00",
        );
        assert_eq!(
            select_author(std::slice::from_ref(&ada)),
            Some(Authorship {
                name: "Ada".to_owned(),
                email: "ada@example.com".to_owned(),
                date: Some("2020-01-02T03:04:05+00:00".to_owned()),
            })
        );
        assert_eq!(
            select_author(&[ada, later]),
            Some(Authorship {
                name: "Ada".to_owned(),
                email: "ada@example.com".to_owned(),
                date: None,
            })
        );
        let grace = commit(
            "Other",
            "Grace",
            "grace@example.com",
            "2020-01-02T03:04:05+00:00",
        );
        let ada = commit(
            "Add methods",
            "Ada",
            "ada@example.com",
            "2020-01-02T03:04:05+00:00",
        );
        assert_eq!(select_author(&[ada, grace]), None);
        assert_eq!(select_author(&[]), None);
        let broken = commit("Add methods", "Ada <ops>", "ada@example.com", "not a date");
        assert_eq!(select_author(&[broken]), None);
    }

    #[test]
    fn names_the_project_and_appends_the_source_trailer() {
        assert_eq!(
            pull_message("paper", "overleaf"),
            "chore: merge paper from overleaf"
        );
        assert_eq!(
            pull_message("paper", "https://git.overleaf.com/abc123"),
            "chore: merge paper from Overleaf abc123"
        );
        assert_eq!(
            record_message("docs/my paper", "https://git.overleaf.com/abc123"),
            "chore: record sync of docs/my paper to Overleaf abc123"
        );
        let source = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert_eq!(
            append_source_trailer("feat: add methods", source),
            format!("feat: add methods\n\ntexv-source: {source}\n")
        );
        assert_eq!(
            append_source_trailer(
                "Publish notes\n\nReviewed-by: Ada <ada@example.com>\nTexv-Source: old\n",
                source
            ),
            format!("Publish notes\n\nReviewed-by: Ada <ada@example.com>\ntexv-source: {source}\n")
        );
    }
}
