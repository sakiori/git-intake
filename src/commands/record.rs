//! `record`: writes the upstream files of the checked-out commit, or checks
//! those committed there.

use std::fs;

use anyhow::{Context, Result, bail};

use crate::Exit;
use crate::config::{self, Config};
use crate::git::{Git, abbrev};
use crate::output::say;
use crate::repo::{Bootstrap, NamedBy, Repo};
use crate::upstream_file::{self, Compared};

pub fn run(repo: &Repo, check: bool) -> Result<Exit> {
    let head = repo
        .head()
        .context("no commit is checked out; run the command in a checkout of the repository")?;
    match check {
        true => compare(repo, head),
        false => write(repo, head),
    }
}

/// The commit of the integration branch that `head` builds on: its merge base
/// with the integration tip, fetched from where `config` says.
fn base(repo: &Repo, config: &Config, head: &str) -> Result<String> {
    let from = Bootstrap::of(config, NamedBy::Commit("the checked-out commit".into()));
    let tip = repo.integration_tip(&from)?;
    repo.git.merge_base(head, &tip)?.with_context(|| {
        format!(
            "{} shares no history with the integration branch '{}'",
            abbrev(head),
            config.integration
        )
    })
}

fn write(repo: &Repo, head: &str) -> Result<Exit> {
    // The setting and the file it names land in one commit, so the setting
    // counts before it is committed.
    let root = repo
        .toplevel()
        .context("the repository is bare; run the command in a checkout, which it writes into")?;
    let path = root.join(config::FILE_NAME);
    let text =
        fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
    let config = config::parse(&text)?;
    require_kept(&config, "the checkout")?;
    let mut missing = Vec::new();
    for written in
        upstream_file::write_into(&repo.git, &config, &base(repo, &config, head)?, head, root)?
    {
        let path = written.path;
        let file = match written.file {
            Ok(file) => file,
            Err(why) => {
                missing.push(match root.join(&path).exists() {
                    true => format!(
                        "{why}, but {path} names one: remove the file from the checkout and commit that"
                    ),
                    false => why,
                });
                continue;
            }
        };
        let says = format!("{} {}", file.name(), file.describe());
        if written.changed {
            // `git add` passes over an ignored file that is not tracked yet.
            let ignored = Git::worktree(root)
                .raw(&["check-ignore", "--quiet", "--", &path])?
                .success();
            say!(
                "wrote {path}: {says}; {}",
                match ignored {
                    true => format!(
                        "an ignore rule covers it, so commit it after `git add --force {path}`"
                    ),
                    false => "commit it".to_string(),
                }
            );
        } else {
            say!("{path} is up to date: {says}");
        }
        if let Some(kept) = written.kept {
            say!("{kept}");
        }
    }
    if !missing.is_empty() {
        bail!("nothing to record: {}", missing.join("; "));
    }
    Ok(Exit::Success)
}

/// `record --check`: whether the committed files match the code.
fn compare(repo: &Repo, head: &str) -> Result<Exit> {
    let config = repo.config_at(head)?.with_context(|| {
        format!(
            "no {} is committed at the checked-out commit {}",
            config::FILE_NAME,
            abbrev(head)
        )
    })?;
    require_kept(&config, abbrev(head))?;
    let base = base(repo, &config, head)?;
    let mut exit = Exit::Success;
    for (file, compared) in upstream_file::compare(&repo.git, &base, head)? {
        match compared {
            Compared::Right(kept) => {
                say!("{file} matches the code at {}", abbrev(head));
                if let Some(kept) = kept {
                    say!("{kept}");
                }
            }
            Compared::Nothing(why) => say!("{why}, so there is no {file} to check"),
            Compared::Behind(why) => say!(
                "{why}. That is no mistake: the next update records it, and `git intake record` does so sooner"
            ),
            Compared::Wrong(why) => {
                say!("{why}; run `git intake record` and commit the file");
                exit = Exit::Negative;
            }
        }
    }
    Ok(exit)
}

/// Refuses a configuration, found at `at`, that keeps no upstream file.
fn require_kept(config: &Config, at: &str) -> Result<()> {
    if upstream_file::files(config).is_empty() {
        bail!(
            "no upstream in the {} at {at} sets `record`, which names the file to keep, so there is none to write or \
             check",
            config::FILE_NAME
        );
    }
    Ok(())
}
