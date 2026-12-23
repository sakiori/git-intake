//! The upstream file: the file an upstream's `record` names, which says in
//! the code what the code contains of that upstream: its newest release, and
//! the commit it was taken up to where that is beyond the release. A release
//! tool computes the version of a build from it without asking the upstream.
//!
//! An update commits the file on top of its merges, and again on top of a
//! catch-up merge that leaves it wrong, so that it lands with the code it
//! describes.
//!
//! The rule: the file names the higher of two releases, the newest one the
//! upstream's tags show now whose commit the code contains, and the one the
//! file on the integration branch names, where that branch contains its
//! commit. Only what has landed is trusted: builds whose version was computed
//! from it may be installed, and a lower one would come before them, so it
//! stays when the upstream deletes its tag or moves it. A file that has not
//! landed proves nothing, whoever committed it, and is compared with the
//! upstream's tags each time; nor does one that has landed without the commit
//! it names. One that has landed and cannot be read stops everything, as what
//! it named is not known. Which files there are, and by which tags, is the
//! setting of the commit that lands, which may not leave behind a file that
//! the integration branch keeps. [`Case::expected`] applies the rule, for the
//! comparison and for writing alike.
//!
//! The upstream may also tag a release on a commit the code already contains.
//! The file, right when it was written, then names an older release than the
//! code contains. The checks name that and pass, as nobody made a mistake;
//! an update writes the file anew before it lands.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use semver::Version;
use serde::Deserialize;

use crate::commands::sync::{ATTEMPTS, retry_gap};
use crate::config::{self, Config, Upstream};
use crate::drift;
use crate::forge::patiently;
use crate::git::{Git, abbrev, split_z};
use crate::output::say;
use crate::repo::Repo;
use crate::state::UpdateState;
use crate::sync_record;
use crate::tags::{TagPattern, UpstreamTags};
use crate::upstreams::Fetches;

/// What the file says.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpstreamFile {
    name: String,
    release: Release,
    /// Absent when the code was taken up to the release and no further.
    taken: Option<Taken>,
}

/// The newest release of the upstream that the code contains.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    version: String,
    tag: String,
    commit: String,
}

/// The commit the code was taken up to, and its tag, where the sync record
/// names one.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Taken {
    commit: String,
    tag: Option<String>,
}

fn quote(text: &str) -> String {
    toml::Value::String(text.to_string()).to_string()
}

impl Release {
    fn describe(&self) -> String {
        format!("{} ({})", self.version, self.tag)
    }
}

impl UpstreamFile {
    fn parse(text: &str) -> std::result::Result<Self, String> {
        toml::from_str(text).map_err(|e| e.message().to_string())
    }

    /// The file in the form the tool writes it.
    fn render(&self) -> String {
        let Self {
            name,
            release,
            taken,
        } = self;
        let mut out = format!(
            "# What the code contains of {name}, kept by git intake: every update writes this file\n\
             # anew, and so does `git intake record`.\n\
             name = {}\n\n\
             # The newest release of {name} that the code contains.\n\
             [release]\nversion = {}\ntag = {}\ncommit = {}\n",
            quote(name),
            quote(&release.version),
            quote(&release.tag),
            quote(&release.commit)
        );
        if let Some(taken) = taken {
            out.push_str(&format!(
                "\n# How far the code was taken from {name}, beyond that release.\n\
                 [taken]\ncommit = {}\n",
                quote(&taken.commit)
            ));
            if let Some(tag) = &taken.tag {
                out.push_str(&format!("tag = {}\n", quote(tag)));
            }
        }
        out
    }

    /// The upstream's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The newest upstream commit it says the code contains.
    fn up_to(&self) -> &str {
        match &self.taken {
            Some(taken) => &taken.commit,
            None => &self.release.commit,
        }
    }

    /// The release and the state taken beyond it, for messages.
    pub fn describe(&self) -> String {
        let mut text = self.release.describe();
        if let Some(taken) = &self.taken {
            text.push_str(&format!(", taken up to {}", abbrev(&taken.commit)));
            if let Some(tag) = &taken.tag {
                text.push_str(&format!(" ({tag})"));
            }
        }
        text
    }
}

/// The upstream files a configuration keeps, relative to the repository
/// root.
pub fn files(config: &Config) -> Vec<&str> {
    config
        .upstreams
        .iter()
        .filter_map(|u| u.record.as_ref())
        .map(|r| r.file.as_str())
        .collect()
}

/// The configuration committed at `commit`, which says what upstream files
/// there are. The inner error is that of one that cannot be read and mentions
/// a `record`: there may be files, and nothing tells which.
fn setting(git: &Git, commit: &str) -> Result<Result<Option<Config>>> {
    let err = match config::committed(git, commit)? {
        None => return Ok(Ok(None)),
        Some(Ok(config)) => return Ok(Ok(Some(config))),
        Some(Err(err)) => err,
    };
    let text = git.show_file(commit, config::FILE_NAME)?;
    if !text.is_some_and(|text| text.contains("record")) {
        return Ok(Ok(None));
    }
    Ok(Err(err.context(format!(
        "the {} at {} is invalid, so its upstream files cannot be told",
        config::FILE_NAME,
        abbrev(commit)
    ))))
}

/// The upstream files kept by the configurations committed at `commits`, to
/// tell the tool's own changes from a person's. A configuration that cannot be
/// read adds none: such a commit may lie in the history of a branch for good,
/// and what it changes stays a person's.
pub fn files_at<'a>(git: &Git, commits: impl IntoIterator<Item = &'a str>) -> Result<Vec<String>> {
    let mut found = Vec::new();
    for commit in commits {
        if let Ok(Some(config)) = setting(git, commit)? {
            found.extend(files(&config).into_iter().map(str::to_string));
        }
    }
    Ok(found)
}

/// Whether an update at `commit` has upstream files to write, or may have.
pub fn due_at(git: &Git, commit: &str) -> Result<bool> {
    Ok(setting(git, commit)?.map_or(true, |config| {
        config.is_some_and(|config| !files(&config).is_empty())
    }))
}

/// The file of the upstream `name` as committed at `commit`, by the
/// configuration there; `None` when there is none. One that cannot be read,
/// or contradicts itself or that configuration, is an error.
fn committed(git: &Git, commit: &str, name: &str) -> Result<Option<UpstreamFile>> {
    let config = setting(git, commit)??;
    let record = config
        .as_ref()
        .and_then(|c| c.upstream(name)?.record.as_ref());
    let Some(record) = record else {
        return Ok(None);
    };
    let path = &record.file;
    let Some(text) = git.show_file(commit, path)? else {
        return Ok(None);
    };
    let read = UpstreamFile::parse(&text).and_then(|file| {
        let Release { version, tag, .. } = &file.release;
        let tagged = TagPattern::parse(&record.releases)?.release_version(tag);
        if file.name != name {
            Err(format!("it is about '{}', not '{name}'", file.name))
        } else if tagged.is_some_and(|v| v.to_string() != *version) {
            Err(format!(
                "its tag {tag} is not that of its release {version}"
            ))
        } else {
            Ok(file)
        }
    });
    match read {
        Ok(file) => Ok(Some(file)),
        Err(why) => bail!("{path} at {} cannot be read: {why}", abbrev(commit)),
    }
}

/// [`committed`] at `base`, a commit of the integration branch.
fn on_integration(git: &Git, base: &str, name: &str) -> Result<Option<UpstreamFile>> {
    committed(git, base, name).context(
        "what the upstream file on the integration branch names is not known, and builds whose versions were \
         computed from it may be installed, so nothing is compared with it or written in its place; correct it \
         there first",
    )
}

/// Refuses an integration tip `tip` with an upstream file that cannot be
/// read, before an update starts from it or catches up with it.
pub fn require_readable(git: &Git, tip: &str) -> Result<()> {
    let config = setting(git, tip)??;
    for up in config.iter().flat_map(|c| &c.upstreams) {
        on_integration(git, tip, &up.name)?;
    }
    Ok(())
}

/// What the file of the upstream `name` says at `commit`, for messages.
pub fn said_at(git: &Git, commit: &str, name: &str) -> Result<Option<String>> {
    Ok(committed(git, commit, name)?.map(|file| file.describe()))
}

/// Whether `commit` changes upstream files, by its own configuration, and
/// nothing else. Whoever made it, it holds nothing to keep: an update writes
/// those files anew.
pub fn changes_only_files(git: &Git, commit: &str) -> Result<bool> {
    let files = files_at(git, [commit])?;
    if files.is_empty() {
        return Ok(false);
    }
    // Of a merge, this lists nothing.
    let changed = split_z(&git.run(&[
        "diff-tree",
        "--no-commit-id",
        "--name-only",
        "-r",
        "-z",
        commit,
        "--",
    ])?);
    Ok(!changed.is_empty() && changed.iter().all(|f| files.contains(f)))
}

/// Refuses `commit` when it has a file that a `record` at `base`, the commit of
/// the integration branch it builds on, names and none of its own does:
/// `config` is the one it has. A release tool would go on reading that file,
/// and nothing would compare it.
fn refuse_left_behind(git: &Git, config: Option<&Config>, base: &str, commit: &str) -> Result<()> {
    let kept = config.map(files).unwrap_or_default();
    let before = setting(git, base)??;
    for file in before.iter().flat_map(files) {
        if !kept.contains(&file) && git.path_exists(commit, file)? {
            bail!(
                "{} drops the `record` that names {file} on the integration branch and leaves the file, which \
                 nothing would compare with the code any more; remove the file too, or restore the setting",
                abbrev(commit)
            );
        }
    }
    Ok(())
}

/// One upstream file to compare or write: the one of `commit`, which builds
/// on the commit `base` of the integration branch.
struct Case<'a> {
    git: &'a Git,
    config: &'a Config,
    up: &'a Upstream,
    file: &'a str,
    releases: TagPattern,
    base: &'a str,
    commit: &'a str,
}

/// What the file must say.
struct Expected {
    file: UpstreamFile,
    /// Why it names a release the upstream's tags no longer show, if it does.
    kept: Option<String>,
}

fn cases<'a>(
    git: &'a Git,
    config: &'a Config,
    base: &'a str,
    commit: &'a str,
) -> Result<Vec<Case<'a>>> {
    let mut cases = Vec::new();
    for up in &config.upstreams {
        if let Some(record) = &up.record {
            cases.push(Case {
                git,
                config,
                up,
                file: &record.file,
                releases: TagPattern::parse(&record.releases).map_err(|why| {
                    anyhow::anyhow!(
                        "upstream '{}' record: releases '{}': {why}",
                        up.name,
                        record.releases
                    )
                })?,
                base,
                commit,
            });
        }
    }
    Ok(cases)
}

impl Case<'_> {
    /// What the file must say, or why there is nothing it could name.
    fn expected(&self, tags: &UpstreamTags) -> Result<std::result::Result<Expected, String>> {
        let newest = tags.newest_in(self.git, &self.releases, self.commit)?;
        let named = self.landed()?;
        let (release, kept) = match (newest, named) {
            (newest, Some((version, named))) if newest.as_ref().is_none_or(|n| n.1 <= version) => {
                let kept = self.lost(tags, &named);
                (named, kept)
            }
            (Some((found, version)), _) => {
                let release = Release {
                    version: version.to_string(),
                    tag: found.tag,
                    commit: found.commit,
                };
                (release, None)
            }
            (None, _) => {
                return Ok(Err(format!(
                    "{} contains no release of upstream '{}' ({}) whose tag matches '{}'",
                    abbrev(self.commit),
                    self.up.name,
                    crate::redact::redacted(&self.up.url),
                    self.up.record.as_ref().map_or("", |r| &r.releases)
                )));
            }
        };
        let own = sync_record::own(self.git, self.config, self.commit)?.remove(&self.up.name);
        let mut fetches = Fetches::with(self.git);
        let synced =
            drift::last_synced_offline_of(self.git, &mut fetches, self.up, own, self.commit)?;
        let taken = match synced {
            Some((commit, tag)) if !self.git.is_ancestor(&commit, &release.commit)? => {
                Some(Taken { commit, tag })
            }
            _ => None,
        };
        Ok(Ok(Expected {
            file: UpstreamFile {
                name: self.up.name.clone(),
                release,
                taken,
            },
            kept,
        }))
    }

    /// The release the file on the integration branch names, at the commit
    /// this one builds on, when that commit contains the release's. One that
    /// only this commit contains came with the update, and no build of the
    /// integration branch had it.
    fn landed(&self) -> Result<Option<(Version, Release)>> {
        let Some(file) = on_integration(self.git, self.base, &self.up.name)? else {
            return Ok(None);
        };
        let release = file.release;
        let version = self
            .releases
            .release_version(&release.tag)
            .filter(|v| v.to_string() == release.version);
        Ok(match version {
            Some(version) if self.base_contains(&release.commit)? => Some((version, release)),
            _ => None,
        })
    }

    /// Whether the commit of the integration branch contains `commit`, as a
    /// file names it.
    fn base_contains(&self, commit: &str) -> Result<bool> {
        Ok(crate::port::is_full_id(commit)
            && self.git.object_exists(commit)?
            && self.git.is_ancestor(commit, self.base)?)
    }

    /// That the upstream does not have the tag of `release` where the file
    /// says, for messages.
    fn lost(&self, tags: &UpstreamTags, release: &Release) -> Option<String> {
        let (name, tag, at) = (&self.up.name, &release.tag, abbrev(&release.commit));
        let what = match tags.commit(tag) {
            Some(now) if now.eq_ignore_ascii_case(&release.commit) => return None,
            Some(now) => format!("'{name}' moved its tag {tag} from {at} to {}", abbrev(now)),
            None => format!("'{name}' has no tag {tag}, which the file names at {at}"),
        };
        Some(format!(
            "{what}. {} keeps naming the release {}: the code still contains its commit, and builds whose versions \
             were computed from it may be installed, which a version computed from a lower release would not replace",
            self.file, release.version
        ))
    }

    /// Compares the committed file with what it must say.
    fn compare(&self) -> Result<Compared> {
        let (file, at) = (self.file, abbrev(self.commit));
        let tags = UpstreamTags::read(self.git, self.up)?;
        let expected = self.expected(&tags)?;
        let said = match self.git.show_file(self.commit, file)? {
            None => None,
            Some(text) => match UpstreamFile::parse(&text) {
                Ok(said) => Some(said),
                Err(why) => return Ok(Compared::Wrong(format!("{file} is invalid: {why}"))),
            },
        };
        let expected = match (expected, &said) {
            (Ok(expected), _) => expected,
            (Err(why), None) => return Ok(Compared::Nothing(why)),
            (Err(why), Some(said)) => {
                return Ok(Compared::Wrong(format!(
                    "{file} names the release {}, but {why}",
                    said.release.describe()
                )));
            }
        };
        if said.as_ref() == Some(&expected.file) {
            return Ok(Compared::Right(expected.kept));
        }
        if self.tagged_later(&tags, said.as_ref(), &expected.file)? {
            return Ok(Compared::Behind(format!(
                "'{}' tagged its release {} at a commit the code already contained when {}",
                self.up.name,
                expected.file.release.describe(),
                match said {
                    Some(said) =>
                        format!("{file} was written, which names {}", said.release.version),
                    None => format!("it was last taken, so there is no {file} yet"),
                }
            )));
        }
        let why = match said {
            None => format!("no {file} is committed at {at}"),
            Some(said) => self.difference(&said, &expected.file),
        };
        Ok(Compared::Wrong(match expected.kept {
            None => why,
            Some(kept) => format!("{why}. {kept}"),
        }))
    }

    /// Whether `said` differs from `now` only because the upstream tagged
    /// releases since, at commits that were contained already: without them it
    /// is what the file must say.
    fn tagged_later(
        &self,
        tags: &UpstreamTags,
        said: Option<&UpstreamFile>,
        now: &UpstreamFile,
    ) -> Result<bool> {
        let Some(said) = said else {
            // The setting landed before there was a release to name.
            return Ok(files_at(self.git, [self.base])?
                .iter()
                .any(|f| f == self.file)
                && !self.git.path_exists(self.base, self.file)?);
        };
        let Some(version) = self.releases.release_version(&said.release.tag) else {
            return Ok(false);
        };
        let before = tags.without_above(&self.releases, &version);
        // A release beyond what was taken came with commits the file does not
        // know of.
        Ok(self.expected(&before)?.is_ok_and(|e| e.file == *said)
            && self.git.is_ancestor(&now.release.commit, said.up_to())?)
    }

    /// How `said`, the committed file, differs from `now`, what it must say.
    fn difference(&self, said: &UpstreamFile, now: &UpstreamFile) -> String {
        let (file, name) = (self.file, &self.up.name);
        let (old, new) = (&said.release, &now.release);
        if said.name != now.name {
            format!("{file} is about '{}', not '{name}'", said.name)
        } else if (&old.version, &old.tag) != (&new.version, &new.tag) {
            format!(
                "{file} names the release {}, but the newest release of '{name}' that {} contains is {}",
                old.describe(),
                abbrev(self.commit),
                new.describe()
            )
        } else if old.commit != new.commit {
            format!(
                "{file} names {} as the commit of the release {}, which is {}",
                abbrev(&old.commit),
                old.describe(),
                abbrev(&new.commit)
            )
        } else {
            format!(
                "{file} says {}, but the code was taken from '{name}' up to {}",
                said.describe(),
                match &now.taken {
                    Some(Taken {
                        commit,
                        tag: Some(tag),
                    }) => format!("{} ({tag})", abbrev(commit)),
                    _ => abbrev(now.up_to()).to_string(),
                }
            )
        }
    }
}

/// How the file committed at a commit compares with what it must say. Every
/// text names the file or the upstream.
pub enum Compared {
    /// It says just that; with why it names a release the upstream's tags no
    /// longer show, if it does.
    Right(Option<String>),
    /// The code contains no release, for this reason, and there is no file.
    Nothing(String),
    /// It was right when it was written, and the upstream has tagged a
    /// release on a contained commit since.
    Behind(String),
    /// It is wrong, for this reason.
    Wrong(String),
}

/// Compares each upstream file `commit` keeps, by its own configuration, with
/// what the rule of this module says of it. `base` is the commit of the
/// integration branch that `commit` builds on. Returns each file with the
/// outcome.
pub fn compare(git: &Git, base: &str, commit: &str) -> Result<Vec<(String, Compared)>> {
    let config = setting(git, commit)??;
    refuse_left_behind(git, config.as_ref(), base, commit)?;
    let Some(config) = config else {
        return Ok(Vec::new());
    };
    cases(git, &config, base, commit)?
        .iter()
        .map(|case| Ok((case.file.to_string(), case.compare()?)))
        .collect()
}

/// Why the upstream files committed at `commit` cannot land as they are, by
/// [`compare`]: one is wrong, or behind the upstream's tags. `None` when
/// they can.
pub fn outdated(git: &Git, base: &str, commit: &str) -> Result<Option<String>> {
    let reasons: Vec<String> = compare(git, base, commit)?
        .into_iter()
        .filter_map(|(_, compared)| match compared {
            Compared::Behind(why) | Compared::Wrong(why) => Some(why),
            Compared::Right(_) | Compared::Nothing(_) => None,
        })
        .collect();
    Ok((!reasons.is_empty()).then(|| reasons.join("; ")))
}

/// What [`write_into`] did with one file.
pub struct Written {
    pub path: String,
    pub file: std::result::Result<UpstreamFile, String>,
    /// Whether the file in the checkout said something else before.
    pub changed: bool,
    /// Why it names a release the upstream's tags no longer show, if it does.
    pub kept: Option<String>,
}

/// Writes the upstream files of `commit`, which builds on the commit `base`
/// of the integration branch, into the checkout at `root`. A file that says
/// the same already stays as it is, whatever its comments. A commit without a
/// release of the upstream gets no file, for the reason returned.
pub fn write_into(
    git: &Git,
    config: &Config,
    base: &str,
    commit: &str,
    root: &Path,
) -> Result<Vec<Written>> {
    let mut written = Vec::new();
    for case in cases(git, config, base, commit)? {
        let path = case.file.to_string();
        let Expected { file, kept } = match case.expected(&UpstreamTags::read(git, case.up)?)? {
            Ok(expected) => expected,
            Err(why) => {
                written.push(Written {
                    path,
                    file: Err(why),
                    changed: false,
                    kept: None,
                });
                continue;
            }
        };
        let at = root.join(&path);
        let now = fs::read_to_string(&at).ok();
        let changed = now
            .and_then(|text| UpstreamFile::parse(&text).ok())
            .as_ref()
            != Some(&file);
        if changed {
            if let Some(dir) = at.parent() {
                fs::create_dir_all(dir)
                    .with_context(|| format!("cannot create {}", dir.display()))?;
            }
            fs::write(&at, file.render())
                .with_context(|| format!("cannot write {}", at.display()))?;
        }
        written.push(Written {
            path,
            file: Ok(file),
            changed,
            kept,
        });
    }
    Ok(written)
}

/// Commits the upstream files on the update branch where they do not say what
/// the update head contains, by the configuration there. Run once every
/// upstream is merged and after every catch-up merge, before the checks, so
/// that they cover it, and again before the update lands.
pub fn write(repo: &Repo, state: &mut UpdateState) -> Result<()> {
    let wt = Git::worktree(&state.worktree);
    let merged = wt.line(&["rev-parse", "HEAD"])?;
    let written = match setting(&repo.git, &merged)?? {
        Some(config) => patiently(ATTEMPTS, retry_gap(), || {
            write_into(&repo.git, &config, &state.base, &merged, &state.worktree)
        })?,
        None => Vec::new(),
    };
    for Written {
        path, file, kept, ..
    } in &written
    {
        let commit = |message: &str| {
            // The checks run later on the whole tree; a hook of the downstream
            // may need what only its install command brings.
            wt.run(&[
                "commit",
                "--quiet",
                "--no-verify",
                "-m",
                message,
                "--",
                path,
            ])
        };
        let file = match file {
            Ok(file) => file,
            Err(why) if !repo.git.path_exists(&merged, path)? => {
                say!("no {path} written: {why}");
                continue;
            }
            Err(why) if repo.git.path_exists(&state.base, path)? => bail!(
                "{why}, but {path} names one. While the update is in progress, remove the file in {}, commit that and \
                 run `git intake continue`; once `sync` or `land` has discarded it, remove the file on '{}'. Where \
                 `releases` in the upstream's `record` is wrong, correct that there instead",
                state.worktree.display(),
                state.config.integration
            ),
            // The release it named came with this update and is gone.
            Err(why) => {
                wt.run(&["rm", "--quiet", "--force", "--", path])?;
                commit(&format!(
                    "sync: remove {path}, which has no release to name"
                ))?;
                say!("removed {path}: {why}");
                continue;
            }
        };
        let name = &file.name;
        if let Some(kept) = kept {
            say!("{name}: {kept}");
        }
        // An earlier run may have stopped between the file and its commit.
        let text = repo.git.show_file(&merged, path)?;
        if text.is_some_and(|text| UpstreamFile::parse(&text).as_ref() == Ok(file)) {
            continue;
        }
        // The setting names the file, so no ignore rule keeps it out.
        wt.run(&["add", "--force", "--", path])?;
        commit(&format!(
            "sync({name}): record {name} {}",
            file.release.describe()
        ))?;
        say!("{name}: recorded {} in {path}", file.describe());
    }
    if state.upstream_files_due {
        state.upstream_files_due = false;
        repo.save_state(state)?;
    }
    Ok(())
}

/// Refuses an update whose upstream files are due but not committed yet, as a
/// run stopped after its last merge leaves it.
pub fn require_written(state: &UpdateState) -> Result<()> {
    if state.upstream_files_due {
        bail!(
            "every queued upstream is merged, but the upstream file is not brought up to date yet; run `git intake continue`"
        );
    }
    Ok(())
}

/// Takes the integration branch's side of the upstream files among `files`
/// in the conflicted catch-up merge in progress in `wt`, whose first parent is
/// the integration tip: a file it no longer has goes, and [`write`] corrects
/// one it has once the merge is made. Any other conflict stays.
pub fn resolve(wt: &Git, files: &[String]) -> Result<()> {
    for file in wt.unmerged_files()?.iter().filter(|f| files.contains(f)) {
        if wt.path_exists("HEAD", file)? {
            wt.run(&["checkout", "--quiet", "--ours", "--", file])?;
            wt.run(&["add", "--force", "--", file])?;
        } else {
            wt.run(&["rm", "--quiet", "--force", "--", file])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_round_trips() {
        let mut file = UpstreamFile {
            name: "app".into(),
            release: Release {
                version: "1.2.3".into(),
                tag: "v1.2.3".into(),
                commit: "a".repeat(40),
            },
            taken: None,
        };
        assert_eq!(UpstreamFile::parse(&file.render()).unwrap(), file);
        assert_eq!(file.up_to(), "a".repeat(40));
        assert_eq!(file.describe(), "1.2.3 (v1.2.3)");
        for tag in [None, Some("odd\"tag".to_string())] {
            file.taken = Some(Taken {
                commit: "b".repeat(40),
                tag,
            });
            assert_eq!(UpstreamFile::parse(&file.render()).unwrap(), file);
            assert_eq!(file.up_to(), "b".repeat(40));
        }
        assert_eq!(
            file.describe(),
            "1.2.3 (v1.2.3), taken up to bbbbbbbbbbbb (odd\"tag)"
        );
        assert!(UpstreamFile::parse("name = \"app\"\nother = 1\n").is_err());
    }
}
