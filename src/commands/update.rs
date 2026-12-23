//! `start`, `continue` and `abort`: taking the upstreams in on the update
//! branch. A follow upstream is merged up to its target here; a port
//! upstream's plan is carried out by [`port_plan`](super::port_plan).

use std::collections::HashMap;
use std::fs;

use anyhow::{Context, Result, bail};

use crate::Exit;
use crate::changeset;
use crate::cli::UpstreamTarget;
use crate::commands::merge_request;
use crate::commands::{catch_up, port_plan};
use crate::config::{Config, Mode, PublishVia, Upstream};
use crate::drift::{self, DriftState};
use crate::git::{Git, Output, abbrev};
use crate::output::say;
use crate::port::{self, PlanLine};
use crate::repo::{Repo, bullet};
use crate::state::{
    CatchUpStep, ConflictFile, CopyStep, FollowMerge, MergeKind, PlannedCommit, PortPlan,
    QueuedUpstream, Resolution, Stored, UPDATE_BRANCH, UpdateState, UpstreamStep, Work,
};
use crate::sync_record::{self, Chosen, Record};
use crate::tags::{self, TagPattern, UpstreamTags};
use crate::target;
use crate::upstream_file;
use crate::upstreams::{self, Fetches};

/// `start`: fetches the selected upstreams and queues each one with work to
/// do. A follow upstream gets a fixed target, the fetched tip or the commit
/// its revision names, and is merged; a port upstream gets a plan of its
/// pending commits, and the update stops for the plan to be edited. The
/// upstreams in `rewritten` count as named, each with its revision, and are
/// taken although their branch was rewritten.
pub fn start(
    repo: &Repo,
    targets: &[UpstreamTarget],
    rewritten: &[UpstreamTarget],
) -> Result<Exit> {
    if let Some(state) = repo.state()? {
        refuse_in_progress(&state)?;
    }
    let accepted = |name: &str| rewritten.iter().any(|t| t.name == name);
    let targets: Vec<&UpstreamTarget> = targets.iter().chain(rewritten).collect();
    let names: Vec<String> = targets.iter().map(|t| t.name.clone()).collect();
    let mut repeated: Vec<&str> = names
        .iter()
        .enumerate()
        .filter(|(i, n)| names[..*i].contains(n))
        .map(|(_, n)| n.as_str())
        .collect();
    repeated.sort_unstable();
    repeated.dedup();
    if !repeated.is_empty() {
        bail!(
            "each upstream may be named once; named more than once: {}",
            repeated.join(", ")
        );
    }
    let loaded = repo.load_config()?;
    let config = loaded.config;
    let base = loaded.tip;
    config.select(&names)?;
    let worktree = repo.place_update_worktree()?;
    refuse_leftovers(repo, &worktree)?;
    let git = &repo.git;
    let publish = &config.publish;
    if publish.via == PublishVia::MergeRequest {
        crate::pause::warn_if_on(repo, publish, &config.upstreams);
        merge_request::require_startable(repo, publish, &config.integration)?;
    }
    let selected = config.select(&names)?;

    let mut fetches = Fetches::new(repo);
    let mut tips = HashMap::new();
    let mut fetch_failures = Vec::new();
    for up in &selected {
        match fetches.upstream(up)? {
            Ok(tip) => {
                tips.insert(up.name.clone(), tip);
            }
            Err(why) => fetch_failures.push(format!("upstream '{}': {why}", up.name)),
        }
    }
    if !fetch_failures.is_empty() {
        bail!(
            "cannot fetch the selected upstreams:\n{}",
            bullet(&fetch_failures)
        );
    }

    let fetched_tips: Vec<String> = tips.values().cloned().collect();
    let latest = sync_record::latest(git, &sync_record::records(git, &base, &fetched_tips)?)?;
    let mut refusals = Vec::new();
    let mut queue = Vec::new();
    let mut current = Vec::new();
    for up in &selected {
        let tip = &tips[&up.name];
        let rev = targets
            .iter()
            .find(|t| t.name == up.name)
            .and_then(|t| t.rev.clone());
        // A follow target is named by the upstream's tags, and a revision
        // may be one of them.
        let tags = if up.mode == Mode::Follow || rev.is_some() {
            match UpstreamTags::list(git, up)? {
                Ok(tags) => tags,
                Err(why) => {
                    refusals.push(why);
                    continue;
                }
            }
        } else {
            UpstreamTags::default()
        };
        let fetched = Fetched {
            tip,
            tags: &tags,
            within_limit: true,
        };
        let queued = match up.mode {
            Mode::Follow => queue_follow(
                repo,
                &base,
                up,
                latest.get(&up.name),
                fetched,
                rev,
                accepted(&up.name),
            )?,
            Mode::Port if accepted(&up.name) => Queued::Refused(format!(
                "upstream '{}' is in port mode, which takes no --rewritten: list the commits its rewrite left \
                 off the branch under `retired` in its journal (see Recovering from a rewrite)",
                up.name
            )),
            Mode::Port => queue_port(
                repo,
                &base,
                up,
                latest.get(&up.name),
                fetched,
                &fetched_tips,
                rev,
            )?,
        };
        match queued {
            Queued::Work(q) => queue.push(*q),
            Queued::Current(message) => current.push(message),
            Queued::Refused(why) => refusals.push(why),
        }
    }
    if !refusals.is_empty() {
        bail!("cannot start the update:\n{}", bullet(&refusals));
    }
    for message in &current {
        say!("{message}");
    }
    if queue.is_empty() {
        say!("every selected upstream is current; nothing to update");
        return Ok(Exit::Success);
    }

    let mut state = begin(repo, config, &base, worktree, queue)?;
    drop(fetches);
    finish_advance(repo, &mut state)
}

/// Refuses a new update while one is in progress, naming its step and the
/// next command.
pub fn refuse_in_progress(state: &UpdateState) -> Result<()> {
    let wt = Git::worktree(&state.worktree);
    bail!(
        "an update is already in progress (worktree {}), at the step {}; next: {}",
        state.worktree.display(),
        step_name(state, &wt)?.replace('_', " "),
        next_step(state, &wt)?
    )
}

/// Refuses when an interrupted update left its worktree at `worktree` or
/// its branch behind, or something else is at `worktree`.
pub fn refuse_leftovers(repo: &Repo, worktree: &std::path::Path) -> Result<()> {
    if repo.update_worktree_registered()? || repo.update_branch_exists()? {
        bail!(
            "an interrupted update left its worktree or the branch '{UPDATE_BRANCH}' behind; run `git intake abort` to remove them"
        );
    }
    if std::fs::symlink_metadata(worktree).is_ok() {
        bail!(
            "{} exists, where the update worktree is placed, but git does not register it as a worktree; the tool \
             removes only what it created. Move it away or remove it yourself, then run the command again",
            worktree.display()
        );
    }
    Ok(())
}

/// Creates the update worktree and branch at `base` and the update's state,
/// holds the update's upstream references, and says what it queued.
pub fn begin(
    repo: &Repo,
    config: Config,
    base: &str,
    worktree: std::path::PathBuf,
    queue: Vec<QueuedUpstream>,
) -> Result<UpdateState> {
    let git = &repo.git;
    upstream_file::require_readable(git, base)?;
    repo.exclude_update_worktree()?;
    git.run(&["config", "rerere.enabled", "true"])?;
    fs::create_dir_all(&repo.paths.root)
        .with_context(|| format!("cannot create {}", repo.paths.root.display()))?;
    git.run(&[
        "worktree",
        "add",
        "--quiet",
        "-b",
        UPDATE_BRANCH,
        &worktree.to_string_lossy(),
        base,
    ])?;
    let mut state = UpdateState::new(config, base.to_string(), worktree, queue);
    state.main_worktree = repo.main_checkout()?;
    for q in &state.upstreams {
        if let Some(plan) = q.port() {
            let listed: Vec<(String, String)> = plan
                .commits
                .iter()
                .map(|c| (c.commit.clone(), c.subject.clone()))
                .collect();
            fs::write(&plan.plan, port::render_plan(&q.name, &listed))
                .with_context(|| format!("cannot write {}", plan.plan.display()))?;
        }
    }
    repo.save_state(&state)?;
    // The update holds its references from now on.
    upstreams::hold(git, &state)?;
    say!(
        "update started from '{}/{}' at {} in {}",
        state.config.publish.remote,
        state.config.integration,
        abbrev(base),
        state.worktree.display()
    );
    for q in &state.upstreams {
        match &q.work {
            Work::Follow(f) => say!(
                "{}: queued at {} ({} new commit{})",
                q.name,
                described(&f.target, f.named_by(q)),
                f.commits,
                plural(f.commits)
            ),
            Work::Port(p) => {
                let n = p.commits.len() as u64;
                let limit = match &q.rev {
                    Some(rev) => format!(
                        " up to {rev}; {} later pending commit{} left out",
                        p.left_out,
                        plural(p.left_out)
                    ),
                    None => String::new(),
                };
                say!("{}: {n} pending commit{} planned{limit}", q.name, plural(n));
            }
        }
    }
    Ok(state)
}

/// What `start` fetched of one selected upstream: its branch tip, and the
/// tags of its repository when it needs them.
#[derive(Clone, Copy)]
pub struct Fetched<'a> {
    pub tip: &'a str,
    pub tags: &'a UpstreamTags,
    /// Whether `max_conflicts` picks the target, which takes a prediction per
    /// tag; otherwise the newest release is the target.
    pub within_limit: bool,
}

/// What `start` makes of one selected upstream.
pub enum Queued {
    Work(Box<QueuedUpstream>),
    /// Nothing to do; the message says so.
    Current(String),
    Refused(String),
}

/// Fixes a follow upstream's target and decides how it is merged.
///
/// The target is the commit `rev` names, the newest release tag on the
/// fetched branch when the upstream has a `tags` pattern, or the fetched
/// tip. The upstream tag that names it goes into the sync record.
///
/// A rewritten upstream is refused unless `rewritten` accepts its rewrite;
/// its merge then takes the last synced commit as its base.
pub fn queue_follow(
    repo: &Repo,
    base: &str,
    up: &Upstream,
    last: Option<&Record>,
    Fetched {
        tip,
        tags,
        within_limit,
    }: Fetched,
    rev: Option<String>,
    rewritten: bool,
) -> Result<Queued> {
    let git = &repo.git;
    let d = drift::evaluate(git, base, up, last, Ok(tip))?;
    let merge_base = match (d.state == DriftState::Rewritten, rewritten) {
        (false, false) => None,
        (true, false) => {
            return Ok(Queued::Refused(format!(
                "upstream '{}' was rewritten: {}",
                up.name,
                d.detail.unwrap_or_default()
            )));
        }
        (false, true) => {
            let why = match &d.last_synced {
                Some(last) => format!(
                    "{} contains its last synced commit {}",
                    up.source(),
                    abbrev(last)
                ),
                None => "it has no last synced commit".to_string(),
            };
            return Ok(Queued::Refused(format!(
                "upstream '{}' was not rewritten: {why}; name it without --rewritten",
                up.name
            )));
        }
        (true, true) => {
            let last = d.last_synced.clone().unwrap_or_default();
            if !git.object_exists(&last)? {
                return Ok(Queued::Refused(format!(
                    "upstream '{}': its last synced commit {} is not in this repository, so the merge has no \
                     base to take the downstream's changes from; fetch the integration branch's full history \
                     and run the command again",
                    up.name,
                    abbrev(&last)
                )));
            }
            Some(last)
        }
    };
    let pattern = match up.tags.as_deref().map(TagPattern::parse).transpose() {
        Ok(pattern) => pattern,
        Err(why) => bail!("upstream '{}' tags: {why}", up.name),
    };
    let (target, tag, chosen) = match (&rev, &pattern) {
        (Some(rev), _) => match target::resolve(git, &repo.here, up, tags, rev, tip)? {
            Ok(resolved) => {
                let tag = resolved
                    .tag
                    .filter(|t| tags::recordable(t))
                    .or_else(|| tags.naming(pattern.as_ref(), &resolved.commit));
                (resolved.commit, tag, None)
            }
            Err(why) => return Ok(Queued::Refused(why)),
        },
        (None, Some(pattern)) => match within_limit
            .then(|| limited(git, base, up, &d, tags, pattern, tip))
            .transpose()?
            .flatten()
        {
            Some(limited) => {
                say!("{}", limited.describe(up));
                (
                    limited.release.commit,
                    Some(limited.release.tag),
                    Some(Chosen::ConflictLimit),
                )
            }
            None => match tags.release(git, pattern, up.prereleases, tip)? {
                Some(release) => {
                    // The newest release is already taken in, even when the
                    // branch went past it by a revision named before.
                    if matches!(d.state, DriftState::Current | DriftState::Behind)
                        && git.is_ancestor(&release.commit, base)?
                    {
                        return Ok(Queued::Current(format!(
                            "{}: current at {}",
                            up.name,
                            described(&release.commit, Some(&release.tag))
                        )));
                    }
                    (
                        release.commit,
                        Some(release.tag),
                        Some(Chosen::NewestRelease),
                    )
                }
                None => return Ok(Queued::Refused(no_release(up))),
            },
        },
        (None, None) => (
            tip.to_string(),
            tags.naming(None, tip),
            Some(Chosen::BranchTip),
        ),
    };
    let named = tag.as_deref().or(rev.as_deref());
    if let Some(last) = &d.last_synced
        && *last != target
        && git.is_ancestor(&target, last)?
    {
        return Ok(Queued::Refused(format!(
            "upstream '{}': the target {} is older than the last synced commit {}; \
             an update never moves an upstream back",
            up.name,
            described(&target, named),
            abbrev(last)
        )));
    }
    if let Some(last) = &merge_base
        && git.is_ancestor(&target, base)?
    {
        return Ok(Queued::Refused(format!(
            "upstream '{}': the integration branch already contains the target {}, which lacks the last synced \
             commit {}, so taking it changes nothing and the upstream stays rewritten; name a commit of the \
             rewritten branch the integration branch lacks",
            up.name,
            described(&target, named),
            abbrev(last)
        )));
    }
    if matches!(d.state, DriftState::Current | DriftState::Behind)
        && git.is_ancestor(&target, base)?
    {
        return Ok(Queued::Current(format!(
            "{}: current at {}",
            up.name,
            described(&target, named)
        )));
    }
    if let Some(last) = &d.last_synced
        && merge_base.is_none()
        && !git.is_ancestor(last, &target)?
    {
        return Ok(Queued::Refused(format!(
            "upstream '{}': the target {} does not contain the last synced commit {}; \
             name a commit of {} that contains it",
            up.name,
            described(&target, named),
            abbrev(last),
            up.source()
        )));
    }
    let has_record = d.last_synced_source == Some(drift::SyncSource::Record);
    Ok(match merge_kind(git, base, up, &target, has_record)? {
        Ok(kind) => Queued::Work(Box::new(QueuedUpstream {
            name: up.name.clone(),
            fetched: tip.to_string(),
            rev,
            step: UpstreamStep::Pending,
            work: Work::Follow(FollowMerge {
                commits: git.count(base, &target)?,
                target,
                tag,
                chosen,
                previous: d.last_synced.clone(),
                merge_base,
                kind,
                head_before: None,
                merge_commit: None,
                conflicts: Vec::new(),
            }),
        })),
        Err(why) => Queued::Refused(why),
    })
}

/// The tag an update of `up` takes within its `max_conflicts`, when it has
/// the setting, is imported and has a newer tag to take.
pub fn limited(
    git: &Git,
    base: &str,
    up: &Upstream,
    d: &drift::Drift,
    tags: &UpstreamTags,
    pattern: &TagPattern,
    tip: &str,
) -> Result<Option<target::Limited>> {
    if !matches!(d.state, DriftState::Current | DriftState::Behind) {
        return Ok(None);
    }
    target::within_limit(
        git,
        base,
        up,
        (tags, pattern),
        tip,
        d.last_synced.as_deref(),
    )
}

/// Why `start` cannot take a follow upstream at a release.
pub fn no_release(up: &Upstream) -> String {
    format!(
        "upstream '{}': no tag of {} matching '{}' is a {} on {} as fetched; \
         name the target with `git intake start {}=<rev>`",
        up.name,
        crate::redact::redacted(&up.url),
        up.tags.as_deref().unwrap_or_default(),
        if up.prereleases {
            "version without build metadata"
        } else {
            "release version"
        },
        up.source(),
        up.name
    )
}

/// Plans a port upstream: its pending commits, limited to those the named
/// revision contains.
fn queue_port(
    repo: &Repo,
    base: &str,
    up: &Upstream,
    last: Option<&Record>,
    Fetched { tip, tags, .. }: Fetched,
    upstream_tips: &[String],
    rev: Option<String>,
) -> Result<Queued> {
    let git = &repo.git;
    let accounting = match port::standing(git, base, up, last, tip, upstream_tips)
        .and_then(|standing| port::require_plannable(&up.name, standing))
    {
        Ok(a) => a,
        Err(err) => return Ok(Queued::Refused(format!("{err:#}"))),
    };
    let pending = accounting.pending();
    let limit = match &rev {
        None => None,
        Some(rev) => match target::resolve(git, &repo.here, up, tags, rev, tip)? {
            Ok(resolved) => Some(resolved.commit),
            Err(why) => return Ok(Queued::Refused(why)),
        },
    };
    let mut planned = Vec::new();
    for c in &pending {
        if let Some(limit) = &limit
            && !git.is_ancestor(&c.commit, limit)?
        {
            continue;
        }
        planned.push(PlannedCommit {
            commit: c.commit.clone(),
            subject: c.subject.clone(),
            merge: c.merge,
            verb: None,
            note: None,
            copy: CopyStep::None,
            head_before: None,
            copied: None,
            conflicts: Vec::new(),
            failure: None,
            left_out: Vec::new(),
            overlaps: Vec::new(),
        });
    }
    if planned.is_empty() {
        return Ok(Queued::Current(match (&rev, pending.len()) {
            (Some(rev), n) if n > 0 => format!(
                "{}: current up to {rev}; {n} later commit{} pending",
                up.name,
                plural(n as u64)
            ),
            _ => format!(
                "{}: current; every commit after the base {} is taken or decided",
                up.name,
                abbrev(&accounting.base)
            ),
        }));
    }
    Ok(Queued::Work(Box::new(QueuedUpstream {
        name: up.name.clone(),
        fetched: tip.to_string(),
        rev,
        step: UpstreamStep::Plan,
        work: Work::Port(PortPlan {
            plan: repo.paths.plan.clone(),
            base: accounting.base.clone(),
            journal_exists: accounting.journal,
            left_out: (pending.len() - planned.len()) as u64,
            commits: planned,
            takes: Vec::new(),
            journal_commit: None,
            journal_head_before: None,
        }),
    })))
}

/// Decides how a queued upstream is merged, or why it cannot be.
///
/// An upstream counts as synced when it has a sync record or the history
/// shows a last synced commit (see [`drift::adopted_base`]); that decision
/// depends only on the integration branch and the upstream's own branch. A
/// root upstream must be synced. A synced path upstream is merged with the
/// subtree strategy; an unsynced one is imported when its path is absent and
/// refused when the path holds other content.
fn merge_kind(
    git: &Git,
    base: &str,
    up: &Upstream,
    target: &str,
    has_record: bool,
) -> Result<std::result::Result<MergeKind, String>> {
    let synced = has_record || drift::adopted_base(git, base, up, target)?.is_some();
    let Some(path) = &up.path else {
        return Ok(if synced {
            Ok(MergeKind::Root)
        } else {
            Err(format!(
                "upstream '{}' at the repository root shares no history with the integration branch; \
                 create the integration branch from {} first",
                up.name,
                up.source()
            ))
        });
    };
    let exists = git.object_type(base, path)?.is_some();
    Ok(match (synced, exists) {
        (true, true) => Ok(MergeKind::Subtree),
        (true, false) => Err(format!(
            "upstream '{}' was imported before, but path '{path}' was removed on the integration branch; \
             restore the path or correct the configuration",
            up.name
        )),
        (false, false) => match blocking_prefix(git, base, path)? {
            None => Ok(MergeKind::Import),
            Some(prefix) => Err(format!(
                "upstream '{}': '{prefix}' is a file on the integration branch; importing under '{path}' would replace it",
                up.name
            )),
        },
        (false, true) => Err(unrelated_content(up, path)),
    })
}

/// Why a path that holds content outside the upstream's history cannot take it.
pub fn unrelated_content(up: &Upstream, path: &str) -> String {
    format!(
        "upstream '{}': path '{path}' holds content unrelated to the history of {}; \
         no merge on the integration branch brought that history into the path, so it cannot be merged there",
        up.name,
        up.source()
    )
}

/// The first leading component of `path` that exists in `rev` as something
/// other than a directory.
pub fn blocking_prefix(git: &Git, rev: &str, path: &str) -> Result<Option<String>> {
    let parts: Vec<&str> = path.split('/').collect();
    for n in 1..parts.len() {
        let prefix = parts[..n].join("/");
        match git.object_type(rev, &prefix)?.as_deref() {
            None => return Ok(None),
            Some("tree") => {}
            Some(_) => return Ok(Some(prefix)),
        }
    }
    Ok(None)
}

/// How [`advance`] left the update.
pub enum Advanced {
    /// Every queued upstream is merged or its plan carried out.
    Merged,
    /// A port upstream's plan waits to be edited.
    Plan,
    /// A merge or copy stopped, with this exit status.
    Stopped(Exit),
}

/// What a merge that stops on conflicts says beyond the conflicted files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnConflict {
    /// How to resolve them and go on, for an update kept in progress.
    Resolve,
    /// Nothing more: the caller discards the update and says what follows.
    Report,
}

/// Takes in every pending upstream in order, stopping at the first conflict
/// or at a plan to edit, and then commits the update's changesets and upstream
/// files.
pub fn advance(repo: &Repo, state: &mut UpdateState, on_conflict: OnConflict) -> Result<Advanced> {
    for i in 0..state.upstreams.len() {
        let stopped = match (state.upstreams[i].step, &state.upstreams[i].work) {
            (UpstreamStep::Merged, _) => None,
            (UpstreamStep::Plan, Work::Port(plan)) => {
                say!(
                    "{}: the plan is in {}",
                    state.upstreams[i].name,
                    plan.plan.display()
                );
                say!("mark each commit take, skip, have or later, then run `git intake continue`");
                return Ok(Advanced::Plan);
            }
            (_, Work::Follow(_)) => merge_follow(repo, state, i, on_conflict)?,
            (_, Work::Port(_)) => port_plan::carry_out(repo, state, i)?,
        };
        if let Some(exit) = stopped {
            return Ok(Advanced::Stopped(exit));
        }
    }
    if state.changesets_due {
        changeset::write(repo, state)?;
        state.changesets_due = false;
        repo.save_state(state)?;
    }
    upstream_file::write(repo, state)?;
    Ok(Advanced::Merged)
}

/// [`advance`] as `start` and `continue` run it, naming the next command
/// once every upstream is taken in.
fn finish_advance(repo: &Repo, state: &mut UpdateState) -> Result<Exit> {
    Ok(match advance(repo, state, OnConflict::Resolve)? {
        Advanced::Merged => {
            say!(
                "every queued upstream is merged or its plan carried out; next: {}",
                next_step(state, &Git::worktree(&state.worktree))?
            );
            Exit::Success
        }
        Advanced::Plan => Exit::Success,
        Advanced::Stopped(exit) => exit,
    })
}

/// Merges one pending follow upstream. Returns the exit status when the
/// merge stopped on conflicts.
fn merge_follow(
    repo: &Repo,
    state: &mut UpdateState,
    i: usize,
    on_conflict: OnConflict,
) -> Result<Option<Exit>> {
    let wt = Git::worktree(&state.worktree);
    let up = upstream_of(state, i)?;
    let (target, tag, chosen, kind, merge_base) = {
        let f = follow_of(state, i)?;
        (
            f.target.clone(),
            f.tag.clone(),
            f.chosen,
            f.kind,
            f.merge_base.clone(),
        )
    };
    let tag = tag.as_deref();
    let record = Trailers {
        tag,
        chosen,
        merge_base: merge_base.as_deref(),
    };

    // A merge that completed before the state could be saved.
    if carries_record(&wt, &up, &target, tag)? {
        let commit = confirm_merged(&wt, &up, &target, record)?;
        mark_merged(repo, state, i, commit)?;
        return Ok(None);
    }
    if wt.merge_in_progress()? {
        let ours = wt.commit("MERGE_HEAD")?.as_deref() == Some(target.as_str());
        if ours && kind != MergeKind::Import {
            // A merge of this upstream that stopped before the state was
            // saved: its output, saved right after the merge, still says
            // which files rerere resolved. Without it, nothing is
            // labelled as resolved by a recorded resolution.
            follow_mut(state, i)?.head_before = Some(wt.line(&["rev-parse", "HEAD"])?);
            let output = fs::read_to_string(merge_output_path(repo, &up.name)).unwrap_or_default();
            return stop_on_conflict(repo, state, i, &output, on_conflict).map(Some);
        }
        wt.run(&["merge", "--abort"])?;
    }

    let msg = merge_message(&repo.git, &up, &target, record)?;
    let head_before = wt.line(&["rev-parse", "HEAD"])?;
    follow_mut(state, i)?.head_before = Some(head_before);
    repo.save_state(state)?;
    match &merge_base {
        None => say!(
            "{}: merging {} at {}",
            up.name,
            up.source(),
            abbrev(&target)
        ),
        Some(base) => say!(
            "{}: merging {} at {} over its rewrite, with the last synced commit {} as the merge base",
            up.name,
            up.source(),
            abbrev(&target),
            abbrev(base)
        ),
    }

    let failure = match kind {
        MergeKind::Root | MergeKind::Subtree => {
            let output_path = merge_output_path(repo, &up.name);
            repo.paths.remove(&output_path)?;
            let out = match &merge_base {
                Some(base) => merge_over(&wt, &up, &target, base, &msg)?,
                None => {
                    let mut args: Vec<String> = ["merge", "--no-ff", "--no-log", "--no-edit"]
                        .map(String::from)
                        .to_vec();
                    if kind == MergeKind::Subtree {
                        args.push("-X".into());
                        args.push(format!(
                            "subtree={}",
                            up.path.as_deref().unwrap_or_default()
                        ));
                    }
                    args.extend(["-m".to_string(), msg, target.clone()]);
                    wt.raw(&args)?
                }
            };
            save_merge_output(&output_path, &out)?;
            (!out.success()).then_some(out)
        }
        MergeKind::Import => {
            import(&wt, &up, &target, &msg)?;
            None
        }
    };

    match failure {
        None => {
            let commit = confirm_merged(&wt, &up, &target, record)?;
            mark_merged(repo, state, i, commit)?;
            Ok(None)
        }
        Some(out) => {
            if !wt.merge_in_progress()? {
                return Err(anyhow::Error::new(out.into_error()))
                    .with_context(|| format!("merging upstream '{}' failed", up.name));
            }
            let output = format!("{}{}", out.stdout, out.stderr);
            stop_on_conflict(repo, state, i, &output, on_conflict).map(Some)
        }
    }
}

fn follow_of(state: &UpdateState, i: usize) -> Result<&FollowMerge> {
    state.upstreams[i].follow().with_context(|| {
        format!(
            "upstream '{}' is not merged in follow mode",
            state.upstreams[i].name
        )
    })
}

fn follow_mut(state: &mut UpdateState, i: usize) -> Result<&mut FollowMerge> {
    let name = state.upstreams[i].name.clone();
    match &mut state.upstreams[i].work {
        Work::Follow(f) => Ok(f),
        Work::Port(_) => bail!("upstream '{name}' is not merged in follow mode"),
    }
}

/// Merges `target` into the worktree's HEAD with `base` as the merge base,
/// under the upstream's path when it has one, and commits it with `msg` when
/// it is clean. A conflicted merge, or one whose commit failed, is left in
/// progress as `git merge` leaves it, for `continue` to conclude. Returns
/// what git printed, rerere's report included, with the merge's status.
fn merge_over(wt: &Git, up: &Upstream, target: &str, base: &str, msg: &str) -> Result<Output> {
    let mut args = vec!["merge-recursive".to_string()];
    if let Some(path) = &up.path {
        args.push(format!("--subtree={path}"));
    }
    args.extend([base.to_string(), "--".into(), "HEAD".into(), target.into()]);
    let mut out = wt.raw(&args)?;
    if !matches!(out.code, Some(0 | 1)) {
        return Ok(out);
    }
    for (name, content) in [
        ("MERGE_HEAD", format!("{target}\n")),
        ("MERGE_MSG", msg.to_string()),
    ] {
        let path = wt.line(&["rev-parse", "--path-format=absolute", "--git-path", name])?;
        fs::write(&path, content).with_context(|| format!("cannot write {path}"))?;
    }
    let rerere = wt.raw(&["rerere"])?;
    out.stdout.push_str(&rerere.stdout);
    out.stderr.push_str(&rerere.stderr);
    if !out.success() {
        return Ok(out);
    }
    let commit = wt.raw(&["commit", "--no-edit", "-m", msg])?;
    Ok(if commit.success() { out } else { commit })
}

/// Where a merge's output is kept until the update's state records it.
pub fn merge_output_path(repo: &Repo, name: &str) -> std::path::PathBuf {
    repo.paths.logs.join(format!("merge-{name}.out"))
}

/// Saves what a merge or copy printed before anything else can fail, so
/// that a recovery after an interruption still sees rerere's report.
pub fn save_merge_output(path: &std::path::Path, out: &crate::git::Output) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }
    fs::write(path, format!("{}{}", out.stdout, out.stderr))
        .with_context(|| format!("cannot write {}", path.display()))
}

fn mark_merged(repo: &Repo, state: &mut UpdateState, i: usize, commit: String) -> Result<()> {
    say!("{}: merged as {}", state.upstreams[i].name, abbrev(&commit));
    let f = follow_mut(state, i)?;
    settle(&mut f.conflicts);
    f.merge_commit = Some(commit);
    state.upstreams[i].step = UpstreamStep::Merged;
    state.verification = None;
    let name = &state.upstreams[i].name;
    state.changesets_due |= state
        .config
        .upstream(name)
        .is_some_and(|u| !u.changeset.is_empty());
    repo.save_state(state)
}

/// Conflicted files still unresolved when the merge or copy is concluded
/// were resolved by hand.
pub fn settle(conflicts: &mut [ConflictFile]) {
    for c in conflicts {
        if c.resolution == Resolution::Unresolved {
            c.resolution = Resolution::Manual;
        }
    }
}

/// Records the conflicts of the merge stopped in the worktree and reports them.
/// `output` is what the merge printed; rerere reports there the files it
/// resolved from a recorded resolution.
fn stop_on_conflict(
    repo: &Repo,
    state: &mut UpdateState,
    i: usize,
    output: &str,
    on_conflict: OnConflict,
) -> Result<Exit> {
    let wt = Git::worktree(&state.worktree);
    let conflicts = label_conflicts(&wt.unmerged_files()?, &rerere_resolved(output));
    follow_mut(state, i)?.conflicts = conflicts;
    state.upstreams[i].step = UpstreamStep::Conflict;
    repo.save_state(state)?;
    print_conflict(state, i, output, on_conflict);
    Ok(Exit::Negative)
}

/// Files git's rerere reports as resolved from a recorded resolution, either
/// left in the worktree (`Resolved '<path>' ...`) or already staged under
/// `rerere.autoupdate` (`Staged '<path>' ...`). Git runs with `LC_ALL=C`, so
/// these messages are stable.
pub fn rerere_resolved(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|l| {
            let rest = l
                .strip_prefix("Resolved '")
                .or_else(|| l.strip_prefix("Staged '"))?;
            rest.strip_suffix("' using previous resolution.")
        })
        .map(str::to_string)
        .collect()
}

/// Conflicted files and where each resolution comes from: a file rerere
/// reported is resolved by a recorded resolution; every other file left
/// unmerged waits for a resolution by hand.
pub fn label_conflicts(unmerged: &[String], recorded: &[String]) -> Vec<ConflictFile> {
    let mut files: Vec<ConflictFile> = unmerged
        .iter()
        .map(|p| ConflictFile {
            path: p.clone(),
            resolution: if recorded.contains(p) {
                Resolution::Recorded
            } else {
                Resolution::Unresolved
            },
        })
        .collect();
    for p in recorded {
        if !unmerged.contains(p) {
            files.push(ConflictFile {
                path: p.clone(),
                resolution: Resolution::Recorded,
            });
        }
    }
    files
}

/// First import of a path upstream: keep its history with an `ours` merge and
/// read its tree under the path. All or nothing: on any failure the merge is
/// aborted and the upstream stays pending.
fn import(wt: &Git, up: &Upstream, target: &str, msg: &str) -> Result<()> {
    let path = up.path.as_deref().unwrap_or_default();
    let steps = || -> Result<()> {
        wt.run(&[
            "merge",
            "--no-ff",
            "--no-log",
            "-s",
            "ours",
            "--no-commit",
            "--allow-unrelated-histories",
            target,
        ])?;
        wt.run(&["read-tree", &format!("--prefix={path}/"), "-u", target])?;
        wt.run(&["commit", "--no-edit", "-m", msg])?;
        Ok(())
    };
    if let Err(err) = steps() {
        if wt.merge_in_progress().unwrap_or(false) {
            wt.run(&["merge", "--abort"])
                .context("aborting the failed import")?;
        }
        return Err(err.context(format!(
            "importing upstream '{}' under '{path}' failed; the import was undone and the upstream is still pending. \
             Fix the cause, then run `git intake continue`, or run `git intake abort`",
            up.name
        )));
    }
    Ok(())
}

/// Whether HEAD is a merge carrying this upstream's sync record for
/// `target`, naming its upstream tag `tag`.
fn carries_record(wt: &Git, up: &Upstream, target: &str, tag: Option<&str>) -> Result<bool> {
    Ok(sync_record::record_of(wt, "HEAD")?
        .is_some_and(|r| r.upstream == up.name && r.target == target && r.tag.as_deref() == tag))
}

/// Checks that HEAD is a complete merge of the upstream before it is counted
/// as merged: the sync record names the upstream and target, the target is
/// merged, and a path upstream's path exists. Returns HEAD.
fn confirm_merged(wt: &Git, up: &Upstream, target: &str, record: Trailers) -> Result<String> {
    let tag = record.tag;
    let head = wt.line(&["rev-parse", "HEAD"])?;
    let mut problems = Vec::new();
    if !carries_record(wt, up, target, tag)? {
        problems.push(format!(
            "the commit message does not end with the sync record trailers for upstream '{}' and target {}",
            up.name,
            described(target, tag)
        ));
    }
    if !wt.is_ancestor(target, &head)? {
        problems.push(format!("the target {} is not merged", abbrev(target)));
    }
    if let Some(path) = &up.path
        && wt.object_type(&head, path)?.as_deref() != Some("tree")
    {
        problems.push(format!("path '{path}' does not exist in the merge"));
    }
    if !problems.is_empty() {
        bail!(
            "the merge of upstream '{}' at {} in {} is not a complete sync merge:\n{}\n\
             a hook or configuration may have changed the merge; correct the commit (expected message below) \
             and run `git intake continue`, or run `git intake abort`:\n\n{}",
            up.name,
            abbrev(&head),
            wt.dir().display(),
            bullet(&problems),
            message(up, abbrev(target), target, record)
        );
    }
    Ok(head)
}

pub fn upstream_of(state: &UpdateState, i: usize) -> Result<Upstream> {
    let name = &state.upstreams[i].name;
    state
        .config
        .upstream(name)
        .cloned()
        .with_context(|| format!("the update state names unknown upstream '{name}'"))
}

/// What the sync record of a follow upstream's merge says beyond its
/// upstream and target.
#[derive(Clone, Copy)]
struct Trailers<'a> {
    tag: Option<&'a str>,
    chosen: Option<Chosen>,
    /// The last synced commit a merge over a rewrite took as its base.
    merge_base: Option<&'a str>,
}

fn merge_message(git: &Git, up: &Upstream, target: &str, record: Trailers) -> Result<String> {
    Ok(message(up, &git.short(target)?, target, record))
}

fn message(up: &Upstream, short: &str, target: &str, record: Trailers) -> String {
    let mut msg = sync_record::message(
        &up.name,
        &up.source(),
        short,
        target,
        record.tag,
        record.chosen,
    );
    if let Some(base) = record.merge_base {
        msg.push_str(&format!("{}: {base}\n", sync_record::REWRITTEN_TRAILER));
    }
    msg
}

fn print_conflict(state: &UpdateState, i: usize, stderr: &str, on_conflict: OnConflict) {
    let q = &state.upstreams[i];
    let up = state.config.upstream(&q.name);
    let target = q.follow().map(|f| f.target.as_str()).unwrap_or_default();
    say!(
        "{}: conflicts merging {} at {} in {}",
        q.name,
        up.map(Upstream::source).unwrap_or_default(),
        abbrev(target),
        state.worktree.display()
    );
    if q.conflicts().is_empty() {
        say!(
            "the merge stopped without conflicted files:\n{}",
            stderr.trim()
        );
    }
    print_conflicted_files(q.conflicts());
    let merged: Vec<&str> = state
        .upstreams
        .iter()
        .filter(|u| u.step == UpstreamStep::Merged)
        .map(|u| u.name.as_str())
        .collect();
    let pending: Vec<&str> = state
        .upstreams
        .iter()
        .filter(|u| u.step == UpstreamStep::Pending)
        .map(|u| u.name.as_str())
        .collect();
    say!("merged: {}", list_or_none(&merged));
    say!("pending: {}", list_or_none(&pending));
    if on_conflict == OnConflict::Resolve {
        say!(
            "resolve the conflicts in {}, stage them with `git add`, then run `git intake continue`",
            state.worktree.display()
        );
    }
}

/// Lists conflicted files with the source of their resolution.
pub fn print_conflicted_files(conflicts: &[ConflictFile]) {
    for c in conflicts {
        say!("  {}  ({})", c.path, c.resolution.describe());
    }
    if conflicts
        .iter()
        .any(|c| c.resolution == Resolution::Recorded)
    {
        say!(
            "files resolved by a recorded resolution already hold the earlier resolution; review them and stage them"
        );
    }
}

/// `continue`: carries out a plan, concludes the merge or copy stopped on
/// conflicts, and takes in the rest.
pub fn resume(repo: &Repo) -> Result<Exit> {
    let mut state = repo.require_state()?;
    require_worktree(repo, &state)?;
    let wt = Git::worktree(&state.worktree);
    if state.catching_up().is_some() {
        if let catch_up::Concluded::Stopped(exit) = catch_up::conclude(repo, &mut state, true)? {
            return Ok(exit);
        }
        say!("next: {}", next_step(&state, &wt)?);
        return Ok(Exit::Success);
    }
    if let Some(i) = state
        .upstreams
        .iter()
        .position(|u| u.step == UpstreamStep::Conflict)
    {
        match &state.upstreams[i].work {
            Work::Follow(_) => conclude_merge(repo, &mut state, i)?,
            Work::Port(_) => {
                if let Some(exit) = port_plan::conclude_copy(repo, &mut state, i)? {
                    return Ok(exit);
                }
            }
        }
    } else if let Some(i) = state
        .upstreams
        .iter()
        .position(|u| u.step == UpstreamStep::Plan)
    {
        read_plan(repo, &mut state, i)?;
    } else if state.all_merged() {
        say!(
            "every queued upstream is already merged or its plan carried out; next: {}",
            next_step(&state, &wt)?
        );
        return Ok(Exit::Success);
    }
    finish_advance(repo, &mut state)
}

/// Concludes the merge of a follow upstream stopped on conflicts.
fn conclude_merge(repo: &Repo, state: &mut UpdateState, i: usize) -> Result<()> {
    let wt = Git::worktree(&state.worktree);
    let up = upstream_of(state, i)?;
    let (target, tag, chosen, head_before, merge_base) = {
        let f = follow_of(state, i)?;
        (
            f.target.clone(),
            f.tag.clone(),
            f.chosen,
            f.head_before.clone(),
            f.merge_base.clone(),
        )
    };
    let record = Trailers {
        tag: tag.as_deref(),
        chosen,
        merge_base: merge_base.as_deref(),
    };
    if wt.merge_in_progress()? {
        if wt.commit("MERGE_HEAD")?.as_deref() != Some(target.as_str()) {
            bail!(
                "the merge in progress in {} is not the merge of upstream '{}'; conclude or abort it by hand, or run `git intake abort`",
                state.worktree.display(),
                up.name
            );
        }
        let unmerged = wt.unmerged_files()?;
        if !unmerged.is_empty() {
            bail!(
                "upstream '{}' still has unresolved conflicts in {}:\n{}\nresolve them, stage them with `git add`, then run `git intake continue`",
                up.name,
                state.worktree.display(),
                bullet(&unmerged)
            );
        }
        let msg = merge_message(&repo.git, &up, &target, record)?;
        wt.run(&["commit", "--no-edit", "-m", &msg])?;
    } else {
        let head = wt.line(&["rev-parse", "HEAD"])?;
        let concluded = Some(head.as_str()) != head_before.as_deref()
            && wt.commit("HEAD^2")?.as_deref() == Some(target.as_str());
        if !concluded {
            bail!(
                "the merge of upstream '{}' is no longer in progress in {}; run `git intake abort` and start again",
                up.name,
                state.worktree.display()
            );
        }
    }
    let commit = confirm_merged(&wt, &up, &target, record)?;
    mark_merged(repo, state, i, commit)
}

/// Reads the edited plan of a port upstream and records what it says. A
/// plan that cannot be carried out is refused, and nothing changes.
fn read_plan(repo: &Repo, state: &mut UpdateState, i: usize) -> Result<()> {
    let name = state.upstreams[i].name.clone();
    let Work::Port(plan) = &mut state.upstreams[i].work else {
        bail!("upstream '{name}' has no plan");
    };
    let text = fs::read_to_string(&plan.plan).with_context(|| {
        format!(
            "cannot read the plan {}; run `git intake abort` and start again",
            plan.plan.display()
        )
    })?;
    let listed: Vec<(String, String)> = plan
        .commits
        .iter()
        .map(|c| (c.commit.clone(), c.subject.clone()))
        .collect();
    let lines = port::parse_plan(&text, &listed).map_err(|why| {
        anyhow::anyhow!(
            "{why}\nnothing was changed; correct the plan {} and run `git intake continue` again",
            plan.plan.display()
        )
    })?;
    for c in &mut plan.commits {
        c.verb = Some(port::Verb::Later);
        c.note = None;
    }
    for PlanLine { index, verb, note } in &lines {
        plan.commits[*index].verb = Some(*verb);
        plan.commits[*index].note = note.clone();
    }
    plan.takes = lines
        .iter()
        .filter(|l| l.verb == port::Verb::Take)
        .map(|l| l.index)
        .collect();
    let count = |verb| plan.commits.iter().filter(|c| c.verb == Some(verb)).count() as u64;
    say!(
        "{name}: the plan takes {}, skips {}, records {} as present and leaves {} pending",
        count(port::Verb::Take),
        count(port::Verb::Skip),
        count(port::Verb::Have),
        count(port::Verb::Later)
    );
    state.upstreams[i].step = UpstreamStep::Pending;
    repo.save_state(state)
}

/// `abort`: removes the update worktree, branch, plan, upstream references,
/// logs and state. With `--merge-request` it then withdraws the update's
/// merge request through the forge: closes it and deletes its branch.
pub fn abort(repo: &Repo, withdraw: bool) -> Result<Exit> {
    let stored = repo.stored()?;
    let state = match &stored {
        Some(Stored::Update(state)) => Some(state.as_ref()),
        _ => None,
    };
    let waiting = match &stored {
        Some(Stored::Waiting(w)) => Some(w.as_ref()),
        _ => None,
    };
    // The forge is reached before anything is removed, so that a missing
    // token or setting refuses with the update intact.
    let withdrawal = if withdraw {
        // The branches it deletes are never deleted from an upstream.
        let withdrawn = match (&state, &waiting) {
            (Some(s), _) => Withdrawn {
                publish: merge_request::publication(repo, Some(&s.config.publish)),
                integration: s.config.integration.clone(),
                upstreams: crate::identity::Upstreams::new(&repo.git, &s.config.upstreams)?,
            },
            // An earlier release recorded no upstream's URL, and the
            // configuration may be in a form this release refuses.
            (_, Some(w)) => {
                let publish = merge_request::publication(repo, w.publish.as_ref());
                let urls = match &publish {
                    Some(_) => {
                        repo.committed_upstream_urls(&repo.integration_tip(&repo.bootstrap()?)?)?
                    }
                    None => Vec::new(),
                };
                Withdrawn {
                    upstreams: crate::identity::Upstreams::named(&repo.git, urls)?,
                    publish,
                    integration: w.integration.clone(),
                }
            }
            (None, None) => {
                let config = repo.load_config()?.config;
                Withdrawn {
                    upstreams: crate::identity::Upstreams::new(&repo.git, &config.upstreams)?,
                    publish: Some(config.publish),
                    integration: config.integration,
                }
            }
        };
        let publish = withdrawn.publish.clone().context(
            "no publication setting is configured, so the update has no merge request to withdraw",
        )?;
        if publish.via != PublishVia::MergeRequest {
            bail!(
                "'{}' is published by push, which opens no merge request; run `git intake abort` to remove the \
                 local update",
                publish.remote
            );
        }
        merge_request::connect(repo, &publish)?;
        Some((publish, withdrawn))
    } else {
        None
    };
    let earlier_state = match waiting {
        Some(w) if !withdraw => Some(merge_request::earlier_state(repo, w)),
        _ => None,
    };
    let mut removed = repo.remove_update_artifacts()?;
    removed.extend(repo.remove_plan()?);
    if let Some(stored) = &stored {
        removed.extend(
            upstreams::release_refs(&repo.git, stored.upstream_names())?
                .into_iter()
                .map(|r| format!("reference {r}")),
        );
    }
    removed.extend(repo.remove_logs()?);
    repo.paths.remove(&repo.paths.state)?;
    for r in &removed {
        say!("removed {r}");
    }
    match &stored {
        // The withdrawal below says what it changes on the forge.
        Some(_) if withdrawal.is_some() => say!("update aborted"),
        // What `finish` or `sync` published stays as it is.
        Some(_) => say!("update aborted; abort changed nothing on the publish remote"),
        None if !removed.is_empty() => say!("removed the remains of an interrupted update"),
        None if withdrawal.is_none() => say!("no update is in progress; nothing to abort"),
        None => {}
    }
    if let Some((publish, w)) = withdrawal {
        let earlier = waiting.map(|w| &w.merge_request);
        merge_request::withdraw(repo, &publish, &w.integration, earlier, &w.upstreams)?;
        return Ok(Exit::Success);
    }
    if let Some(carried) = state.and_then(|s| s.carried_from.as_ref()) {
        say!(
            "the update was carried on from {}, which stays open; `git intake abort --merge-request` withdraws it",
            carried.url
        );
    }
    if let (Some(w), Some(found)) = (waiting, &earlier_state) {
        say!(
            "{found}; it is kept, with its branch '{}'; `git intake abort --merge-request` withdraws it",
            w.merge_request.branch
        );
    }
    if stored.is_some() {
        return Ok(Exit::Success);
    }
    // With no update in progress, `abort` names the merge request it does
    // not close, when it can read the integration tip; it needs no network
    // otherwise.
    if let Ok(loaded) = repo.load_config()
        && loaded.config.publish.via == PublishVia::MergeRequest
    {
        let publish = &loaded.config.publish;
        let found = merge_request::connect(repo, publish).and_then(|forge| {
            let reqs = merge_request::requests(
                repo,
                forge.as_ref(),
                &publish.remote,
                &loaded.config.integration,
                &[],
            )?;
            Ok((forge.kind(), reqs.open))
        });
        match found {
            Ok((kind, Some(open))) => say!(
                "the update's {} is open; `git intake abort --merge-request` withdraws it",
                merge_request::named(kind, &open)
            ),
            Ok((_, None)) => {}
            Err(err) => {
                say!(
                    "could not read the forge for the update's merge request: {}",
                    crate::redact::redacted(&format!("{err:#}"))
                )
            }
        }
    }
    Ok(Exit::Success)
}

/// The forge and branches `abort --merge-request` withdraws the update's
/// merge request with.
struct Withdrawn {
    /// The publication setting at the integration tip.
    publish: Option<crate::config::Publish>,
    integration: String,
    upstreams: crate::identity::Upstreams,
}

/// Refuses when the update worktree is missing.
pub fn require_worktree(repo: &Repo, state: &UpdateState) -> Result<()> {
    if !state.worktree.exists() || !repo.update_worktree_registered()? {
        bail!(
            "the update worktree {} is missing; run `git intake abort` and start again",
            state.worktree.display()
        );
    }
    Ok(())
}

/// The step an update has reached, as a stable name.
pub fn step_name(state: &UpdateState, wt: &Git) -> Result<&'static str> {
    if let Some(c) = state.catching_up() {
        let merging = wt.dir().exists() && wt.merge_in_progress()?;
        return Ok(if c.step == CatchUpStep::Conflict || merging {
            "catch_up_conflict"
        } else {
            "catch_up"
        });
    }
    if !state.upstream_files_due
        && let Some(h) = head(wt)?
        && catch_up::unverified_head(wt, state, &h)?
    {
        return Ok("catch_up");
    }
    if state
        .upstreams
        .iter()
        .filter_map(|u| u.port())
        .any(|p| p.commits.iter().any(|c| c.copy == CopyStep::CommitFailed))
    {
        return Ok("commit_failed");
    }
    if state
        .upstreams
        .iter()
        .any(|u| u.step == UpstreamStep::Conflict)
    {
        return Ok("conflict");
    }
    if state.upstreams.iter().any(|u| u.step == UpstreamStep::Plan) {
        return Ok("plan");
    }
    if !state.all_merged() {
        return Ok("merging");
    }
    match &state.verification {
        Some(v) if v.passed && Some(v.commit.as_str()) == head(wt)?.as_deref() => Ok("verified"),
        Some(v) if !v.passed => Ok("verification_failed"),
        _ => Ok("merged"),
    }
}

/// The command to run next.
pub fn next_step(state: &UpdateState, wt: &Git) -> Result<String> {
    let by_merge_request = state.config.publish.via == PublishVia::MergeRequest;
    Ok(match step_name(state, wt)? {
        "catch_up_conflict" => format!(
            "resolve the conflicts of the catch-up merge in {}, stage them, then run `git intake continue`",
            state.worktree.display()
        ),
        "catch_up" if state.catching_up().is_some() => "git intake continue".to_string(),
        "catch_up" if by_merge_request => "git intake finish".to_string(),
        "catch_up" if state.verification.as_ref().is_some_and(|v| !v.passed) => format!(
            "`git intake finish` to verify the catch-up merge again and publish it, or fix the failures on the \
             update branch in {}, commit, then run `git intake verify`",
            state.worktree.display()
        ),
        "catch_up" => "git intake finish".to_string(),
        "conflict" => format!(
            "resolve the conflicts in {}, stage them, then run `git intake continue`",
            state.worktree.display()
        ),
        "commit_failed" => format!(
            "fix what made the commit of the copy fail in {}, stage the result, then run `git intake continue`",
            state.worktree.display()
        ),
        "plan" => match state.upstreams.iter().find_map(|u| u.port()) {
            Some(plan) => format!(
                "mark each commit of the plan {} take, skip, have or later, then run `git intake continue`",
                plan.plan.display()
            ),
            None => "git intake continue".to_string(),
        },
        "merging" => "git intake continue".to_string(),
        "verified" => "git intake finish".to_string(),
        "verification_failed" if by_merge_request => format!(
            "`git intake finish` to publish the update as a merge request, whose pipeline verifies it, or fix the \
             failures on the update branch in {}, commit, then run `git intake verify`",
            state.worktree.display()
        ),
        "verification_failed" => format!(
            "fix the failures on the update branch in {}, commit, then run `git intake verify`",
            state.worktree.display()
        ),
        _ if by_merge_request => {
            "git intake finish, which publishes the update as a merge request; `git intake verify` runs the \
             checks locally first"
                .to_string()
        }
        _ => "git intake verify".to_string(),
    })
}

fn head(wt: &Git) -> Result<Option<String>> {
    if !wt.dir().exists() {
        return Ok(None);
    }
    wt.commit("HEAD")
}

/// A target as shown to the user: its abbreviated commit id, followed by the
/// revision it was named by, if any.
pub fn described(target: &str, rev: Option<&str>) -> String {
    match rev {
        Some(rev) if !names_by_id(rev, target) => format!("{} ({rev})", abbrev(target)),
        _ => abbrev(target).to_string(),
    }
}

/// Whether `rev` is `target`'s own commit id, full or abbreviated, which
/// adds nothing next to the abbreviated target.
fn names_by_id(rev: &str, target: &str) -> bool {
    rev.len() >= 4
        && rev.bytes().all(|b| b.is_ascii_hexdigit())
        && target.starts_with(&rev.to_ascii_lowercase())
}

pub fn plural(n: u64) -> &'static str {
    if n == 1 { "" } else { "s" }
}

pub fn list_or_none(items: &[&str]) -> String {
    if items.is_empty() {
        "none".to_string()
    } else {
        items.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_revision_is_shown_unless_it_is_the_target_id() {
        let target = "782fe977deb6a1b2c3d4e5f60718293a4b5c6d7e";
        assert_eq!(described(target, None), "782fe977deb6");
        assert_eq!(described(target, Some("782fe977deb6")), "782fe977deb6");
        assert_eq!(described(target, Some("782FE97")), "782fe977deb6");
        assert_eq!(described(target, Some(target)), "782fe977deb6");
        assert_eq!(described(target, Some("v1.2")), "782fe977deb6 (v1.2)");
        assert_eq!(
            described(target, Some("782fe977~1")),
            "782fe977deb6 (782fe977~1)"
        );
        assert_eq!(described(target, Some("abcdef")), "782fe977deb6 (abcdef)");
    }

    #[test]
    fn rerere_reports_are_parsed() {
        let out = "Auto-merging a\nCONFLICT (content): Merge conflict in a\nResolved 'a' using previous resolution.\n\
                   Staged 'dir/b c' using previous resolution.\nRecorded preimage for 'd'\n";
        assert_eq!(rerere_resolved(out), vec!["a", "dir/b c"]);
    }

    #[test]
    fn only_reported_files_are_recorded() {
        let files = label_conflicts(&["a".into(), "d".into()], &["a".into(), "b".into()]);
        let labels: Vec<(&str, Resolution)> = files
            .iter()
            .map(|f| (f.path.as_str(), f.resolution))
            .collect();
        assert_eq!(
            labels,
            vec![
                ("a", Resolution::Recorded),
                ("d", Resolution::Unresolved),
                ("b", Resolution::Recorded)
            ]
        );
    }
}
