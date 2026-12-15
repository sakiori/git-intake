//! The changeset an update writes for a follow upstream with `changeset`:
//! a Markdown file in `.changeset/`, in the format of the changesets
//! project, that names the upstream's packages with the bump of the
//! upstream's move and says for the changelog what the release taken
//! changes. A release tool that reads changesets then releases the
//! packages the update changes, without knowing of the update.
//!
//! The bump comes from the upstream releases the update moves between: the
//! `Intake-Tag` of the upstream's last sync record before the update, and
//! the tag of the update's target. Everything is read from history, so
//! that an update started, carried on or redone for the same release writes
//! the same file.

use std::fs;

use anyhow::{Context, Result};
use semver::Version;

use crate::bump::{self, Bump};
use crate::config::{Config, Upstream};
use crate::git::{Git, abbrev};
use crate::output::say;
use crate::release;
use crate::repo::Repo;
use crate::state::UpdateState;
use crate::sync_record::{self, Record};
use crate::tags::TagPattern;
use crate::update_line::{self, History};

/// The directory of the changesets.
pub const DIR: &str = ".changeset";

/// The trailer that marks the commit carrying an upstream's changeset.
pub const TRAILER: &str = "Intake-Changeset";

/// The changeset of one upstream's update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changeset {
    pub upstream: String,
    /// The file, relative to the repository root.
    pub path: String,
    pub bump: Bump,
    /// The version of the upstream release the update takes.
    pub version: Version,
    /// The file's content.
    pub text: String,
}

impl Changeset {
    /// The message of the commit that adds it.
    fn message(&self) -> String {
        format!(
            "sync({name}): add the changeset of {name} {}\n\n{TRAILER}: {name}\n",
            self.version,
            name = self.upstream
        )
    }

    /// How the merge request's description names it.
    pub fn describe(&self) -> String {
        format!("changeset `{}` ({})", self.path, self.bump.as_str())
    }
}

/// The changeset an update writes for one upstream, or why it writes none.
pub type Planned = std::result::Result<Changeset, String>;

/// The changesets of the update in `state`: one for each follow upstream it
/// takes whose configuration names packages, by name, in queue order.
pub fn planned(git: &Git, state: &UpdateState) -> Result<Vec<(String, Planned)>> {
    let taken: Vec<(&Upstream, &str, Option<&str>)> = state
        .upstreams
        .iter()
        .filter_map(|q| {
            let f = q.follow()?;
            let up = state.config.upstream(&q.name)?;
            Some((up, f.target.as_str(), f.tag.as_deref()))
        })
        .filter(|(up, _, _)| !up.changeset.is_empty())
        .collect();
    if taken.is_empty() {
        return Ok(Vec::new());
    }
    // The records of the upstreams' own histories, below their targets, do
    // not count as this repository's.
    let targets: Vec<String> = taken.iter().map(|(_, t, _)| t.to_string()).collect();
    let records = sync_record::records(git, state.start_base(), &targets)?;
    let previous = sync_record::latest(git, &records)?;
    taken
        .iter()
        .map(|(up, target, tag)| {
            let planned = of(git, up, target, *tag, previous.get(&up.name))?;
            Ok((up.name.clone(), planned))
        })
        .collect()
}

/// The changeset of an update of `up` to `target`, which the upstream tag
/// `tag` names, when the downstream carried the release the sync record
/// `previous` names; or why there is none.
fn of(
    git: &Git,
    up: &Upstream,
    target: &str,
    tag: Option<&str>,
    previous: Option<&Record>,
) -> Result<Planned> {
    let pattern = up.tags.as_deref().unwrap_or_default();
    let pattern = TagPattern::parse(pattern)
        .map_err(|why| anyhow::anyhow!("upstream '{}' tags: {why}", up.name))?;
    let version = |tag: Option<&str>| tag.and_then(|t| pattern.target_version(t, true));
    let Some(next) = version(tag) else {
        return Ok(Err(format!(
            "the update takes it at {}, which no release tag matching '{}' names",
            abbrev(target),
            up.tags.as_deref().unwrap_or_default()
        )));
    };
    let Some(previous) = previous else {
        return Ok(Err(
            "no sync record names a release of it before this update, so the size of the move is unknown"
                .to_string(),
        ));
    };
    let Some(before) = version(previous.tag.as_deref()) else {
        return Ok(Err(format!(
            "its last sync record, {}, names no release tag matching '{}', so the size of the move is unknown",
            abbrev(&previous.commit),
            up.tags.as_deref().unwrap_or_default()
        )));
    };
    if before == next {
        return Ok(Err(format!(
            "its last sync record, {}, already names upstream {next}, so nothing moves",
            abbrev(&previous.commit)
        )));
    }
    let bump = Bump::between(&before, &next);
    let mut breaking = Vec::new();
    let mut features = Vec::new();
    let mut fixes = Vec::new();
    for message in release::messages(git, target, Some(&previous.target))? {
        let Some((bump, entry)) = bump::changelog_entry(&message) else {
            continue;
        };
        let entry = without_reference(&entry).to_string();
        match bump {
            Bump::Major => breaking.push(entry),
            Bump::Minor => features.push(entry),
            Bump::Patch => fixes.push(entry),
        }
    }
    let mut text = String::from("---\n");
    for package in &up.changeset {
        text.push_str(&format!("\"{package}\": {}\n", bump.as_str()));
    }
    text.push_str(&format!("---\n\nTakes {} {next}.\n", up.name));
    for (heading, entries) in [
        ("Breaking changes", breaking),
        ("Features", features),
        ("Fixes", fixes),
    ] {
        if entries.is_empty() {
            continue;
        }
        text.push_str(&format!("\n{heading}:\n\n"));
        for entry in entries {
            text.push_str(&format!("- {entry}\n"));
        }
    }
    Ok(Ok(Changeset {
        upstream: up.name.clone(),
        path: path(&up.name, &next),
        bump,
        version: next,
        text,
    }))
}

/// The file of the changeset of `upstream` at `version`, relative to the
/// repository root.
fn path(upstream: &str, version: &Version) -> String {
    format!(
        "{DIR}/{}.md",
        release::label(upstream, version).replace('.', "-")
    )
}

/// `entry` without the trailing reference to the upstream's merge request,
/// ` (#1234)`, which in the downstream's changelog would link to the
/// downstream's own.
fn without_reference(entry: &str) -> &str {
    entry
        .strip_suffix(')')
        .and_then(|e| e.rsplit_once(" (#"))
        .filter(|(_, number)| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
        .map_or(entry, |(subject, _)| subject)
}

/// Commits, on the update branch, each changeset of the update that its
/// line does not carry yet, one commit per upstream, and says why an
/// upstream gets none. Run once every upstream is merged, before the checks,
/// so that they cover it; a repeated run adds nothing.
pub fn write(repo: &Repo, state: &UpdateState) -> Result<()> {
    let git = &repo.git;
    let planned = planned(git, state)?;
    if planned.is_empty() {
        return Ok(());
    }
    let wt = Git::worktree(&state.worktree);
    let head = wt.line(&["rev-parse", "HEAD"])?;
    let history = update_line::describe(git, &state.config, &head, &state.base)?;
    for (name, planned) in planned {
        if history.changeset(&name).is_some() {
            continue;
        }
        let changeset = match planned {
            Ok(changeset) => changeset,
            Err(why) => {
                say!(
                    "{name}: no changeset written: {why}; write one by hand if its packages need it"
                );
                continue;
            }
        };
        let file = state.worktree.join(&changeset.path);
        if let Some(dir) = file.parent() {
            fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        }
        fs::write(&file, &changeset.text)
            .with_context(|| format!("cannot write {}", file.display()))?;
        wt.run(&["add", "--", &changeset.path])?;
        if wt.test(&["diff", "--cached", "--quiet"])? {
            say!(
                "{name}: the update already holds the changeset {}",
                changeset.path
            );
            continue;
        }
        // The checks run later on the whole tree; a hook of the downstream
        // may need what only its install command brings.
        wt.run(&[
            "commit",
            "--quiet",
            "--no-verify",
            "-m",
            &changeset.message(),
        ])?;
        say!(
            "{name}: wrote the changeset {} ({})",
            changeset.path,
            changeset.bump.as_str()
        );
    }
    Ok(())
}

/// Refuses an update whose changesets are due but not committed yet, as a
/// run stopped after its last merge leaves it.
pub fn require_written(state: &UpdateState) -> Result<()> {
    if state.changesets_due {
        anyhow::bail!(
            "every queued upstream is merged, but the update's changesets are not written yet; run `git intake continue`"
        );
    }
    Ok(())
}

/// Why the changeset commit `commit` of `upstream` on the line of
/// `history` is not the one the tool writes: the tool's changes nothing but
/// that upstream's changeset file for the release the update takes. A
/// person's later edit of the file is a commit of its own, without the
/// trailer.
pub fn touched(
    git: &Git,
    config: &Config,
    history: &History,
    commit: &str,
    upstream: &str,
) -> Result<Option<String>> {
    let version = config.upstream(upstream).and_then(|up| {
        let pattern = TagPattern::parse(up.tags.as_deref()?).ok()?;
        pattern.target_version(history.follow(upstream)?.tag.as_deref()?, true)
    });
    let changed = crate::git::lines(&git.run(&[
        "diff-tree",
        "--no-commit-id",
        "--name-only",
        "-r",
        commit,
        "--",
    ])?);
    match version {
        Some(version) if changed == [path(upstream, &version)] => Ok(None),
        _ => Ok(Some(format!(
            "its branch holds {}, a changeset commit of '{upstream}' that changes more or other than the \
             changeset of the release the update takes",
            abbrev(commit)
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trailing_merge_request_reference_is_left_out() {
        assert_eq!(without_reference("relay: add x (#1234)"), "relay: add x");
        assert_eq!(without_reference("add x (#12) to y"), "add x (#12) to y");
        assert_eq!(without_reference("add x (#)"), "add x (#)");
        assert_eq!(without_reference("add x (#12a)"), "add x (#12a)");
        assert_eq!(without_reference("add x(#12)"), "add x(#12)");
        assert_eq!(without_reference("add x"), "add x");
    }
}
