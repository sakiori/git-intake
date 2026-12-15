//! The changeset an update writes for a follow upstream taken at its
//! release tags whose configuration names packages with `changeset`.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use common::forge::branch_tip;
use common::{
    Fork, How, MERGE_REQUEST_BRANCH, Mono, PUBLISH_BY_PUSH, merge_on_fake, mono_config, stderr,
    stdout,
};

const PACKAGES: &str = "changeset = [\"@acme/node\", \"@acme/browser\"]\n";

/// The changeset of the update from 1.7.0 to the release [`minor`] makes.
const MINOR: &str = "---
\"@acme/node\": minor
\"@acme/browser\": minor
---

Takes upstream 1.8.0.

Breaking changes:

- the old API is gone

Features:

- net: a relay

Fixes:

- a crash on start
";

/// Takes the fork's upstream at its `v*` releases, with `extra` settings.
fn at_releases(f: &Fork, extra: &str) {
    f.reconfigure(
        "mode = \"follow\"\n",
        &format!("mode = \"follow\"\ntags = \"v*\"\n{extra}"),
    );
}

/// Pushes one upstream commit per message and tags the last one `tag`;
/// returns it.
fn release(f: &Fork, tag: &str, messages: &[&str]) -> String {
    let mut last = String::new();
    for (i, message) in messages.iter().enumerate() {
        last = f
            .env
            .push_upstream(&f.up, &[(&format!("{tag}-{i}.txt"), "x\n")], message);
    }
    f.env.git(&f.up.work, &["tag", tag, &last]);
    f.env.git(&f.up.work, &["push", "-q", "origin", tag]);
    last
}

/// The release 1.8.0, with a feature, a fix that names its merge request,
/// documentation and a breaking change among its commits.
fn minor(f: &Fork) -> String {
    release(
        f,
        "v1.8.0",
        &[
            "feat(net): a relay",
            "fix: a crash on start (#1234)",
            "docs: a guide",
            "refactor!: the old API is gone\n\nBREAKING CHANGE: callers move to the new one",
        ],
    )
}

/// Moves the upstream's tag `tag` to a new commit with `message`.
fn retag(f: &Fork, tag: &str, message: &str) {
    let c = f
        .env
        .push_upstream(&f.up, &[(&format!("{tag}-again.txt"), "x\n")], message);
    f.env.git(&f.up.work, &["tag", "-f", tag, &c]);
    f.env.git(&f.up.work, &["push", "-q", "-f", "origin", tag]);
}

/// The changeset files of `rev` in `repo`.
fn changesets(f: &Fork, repo: &Path, rev: &str) -> Vec<String> {
    lines(&f.env.git(
        repo,
        &["ls-tree", "-r", "--name-only", rev, "--", ".changeset"],
    ))
}

/// The commits of `range` in `repo` that carry a changeset.
fn changeset_commits(f: &Fork, repo: &Path, range: &str) -> Vec<String> {
    lines(&f.env.git(
        repo,
        &[
            "log",
            "--format=%H",
            "--grep=^Intake-Changeset: upstream$",
            range,
        ],
    ))
}

/// The file `path` at `rev` in `repo`, as committed.
fn show(f: &Fork, repo: &Path, rev: &str, path: &str) -> String {
    let out = f.env.git_output(repo, &["show", &format!("{rev}:{path}")]);
    assert!(out.status.success(), "{rev}:{path}");
    String::from_utf8(out.stdout).unwrap()
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}

/// An update cycle in push mode; the local `main` then follows the publish
/// remote. Returns what `start` said.
fn cycle(f: &Fork) -> String {
    let out = stdout(&f.tool(&["start"]).success());
    f.tool(&["verify"]).success();
    f.tool(&["finish"]).success();
    f.env.assert_no_update(&f.down);
    f.pull();
    out
}

/// A fork in push mode with `changeset` that took the release 1.7.0.
fn fork() -> Fork {
    let f = Fork::new();
    at_releases(&f, PACKAGES);
    release(&f, "v1.7.0", &["feat: the start"]);
    let out = cycle(&f);
    // The downstream carried no recorded release before: the size of the
    // move is unknown, and nothing is written.
    assert!(
        out.contains(
            "upstream: no changeset written: no sync record names a release of it before this update"
        ),
        "{out}"
    );
    assert!(changesets(&f, &f.publish, "main").is_empty());
    f
}

#[test]
fn updates_across_minor_patch_and_incompatible_releases_write_their_changesets() {
    let f = fork();
    let env = &f.env;

    minor(&f);
    let out = cycle(&f);
    assert!(
        out.contains("upstream: wrote the changeset .changeset/upstream-1-8-0.md (minor)"),
        "{out}"
    );
    assert_eq!(
        changesets(&f, &f.publish, "main"),
        [".changeset/upstream-1-8-0.md"]
    );
    assert_eq!(
        show(&f, &f.publish, "main", ".changeset/upstream-1-8-0.md"),
        MINOR
    );
    // A commit of its own after the sync merge, which the checks covered.
    let message = env.git(&f.publish, &["log", "-1", "--format=%B", "main"]);
    assert_eq!(
        message,
        "sync(upstream): add the changeset of upstream 1.8.0\n\nIntake-Changeset: upstream"
    );
    assert!(
        env.git(&f.publish, &["log", "-1", "--format=%s", "main^"])
            .starts_with("sync(upstream): merge upstream/main"),
    );

    release(&f, "v1.8.1", &["fix: a leak", "chore: tidy"]);
    cycle(&f);
    assert_eq!(
        show(&f, &f.publish, "main", ".changeset/upstream-1-8-1.md"),
        "---\n\"@acme/node\": patch\n\"@acme/browser\": patch\n---\n\nTakes upstream 1.8.1.\n\nFixes:\n\n- a leak\n"
    );

    release(&f, "v2.0.0", &["chore: the version"]);
    cycle(&f);
    assert_eq!(
        show(&f, &f.publish, "main", ".changeset/upstream-2-0-0.md"),
        "---\n\"@acme/node\": major\n\"@acme/browser\": major\n---\n\nTakes upstream 2.0.0.\n"
    );
    assert_eq!(
        changesets(&f, &f.publish, "main"),
        [
            ".changeset/upstream-1-8-0.md",
            ".changeset/upstream-1-8-1.md",
            ".changeset/upstream-2-0-0.md"
        ]
    );
}

#[test]
fn without_the_setting_no_changeset_is_written() {
    let f = Fork::new();
    at_releases(&f, "");
    release(&f, "v1.7.0", &["feat: the start"]);
    cycle(&f);
    minor(&f);
    let out = cycle(&f);
    assert!(!out.contains("changeset"), "{out}");
    assert!(changesets(&f, &f.publish, "main").is_empty());
    assert!(
        f.env
            .git(&f.publish, &["log", "-1", "--format=%s", "main"])
            .starts_with("sync(upstream): merge upstream/main")
    );
}

#[test]
fn the_setting_needs_an_upstream_taken_at_its_tags() {
    let f = Fork::new();
    f.reconfigure(
        "mode = \"follow\"\n",
        &format!("mode = \"follow\"\n{PACKAGES}"),
    );
    let err = stderr(&f.tool(&["start"]).code(2));
    assert!(
        err.contains(
            "upstream 'upstream': `changeset` applies to the tags a follow upstream is taken at; set `tags` to \
             their pattern, or remove `changeset`"
        ),
        "{err}"
    );
    f.env.assert_no_update(&f.down);
}

#[test]
fn a_resumed_update_writes_its_changeset_once() {
    let f = fork();
    let env = &f.env;
    f.land(&[("app.txt", "fork\ntwo\nthree\n")], "fork: change");
    minor(&f);
    release(&f, "v1.9.0", &["feat: a first line"]);
    // The first line changes on both sides: the merge stops.
    let c = env.push_upstream(
        &f.up,
        &[("app.txt", "upstream\ntwo\nthree\n")],
        "fix: the first line",
    );
    env.git(&f.up.work, &["tag", "v1.9.1", &c]);
    env.git(&f.up.work, &["push", "-q", "origin", "v1.9.1"]);
    f.tool(&["start"]).code(1);
    let wt = env.update_worktree(&f.down);
    assert!(!wt.join(".changeset").exists());

    fs::write(wt.join("app.txt"), "both\ntwo\nthree\n").unwrap();
    env.git(&wt, &["add", "app.txt"]);
    let out = stdout(&f.tool(&["continue"]).success());
    assert!(
        out.contains("upstream: wrote the changeset .changeset/upstream-1-9-1.md (minor)"),
        "{out}"
    );
    // Another `continue` adds nothing.
    let out = stdout(&f.tool(&["continue"]).success());
    assert!(!out.contains("changeset"), "{out}");
    let base = f.tip();
    assert_eq!(
        changeset_commits(&f, &wt, &format!("{base}..HEAD")).len(),
        1
    );
    f.tool(&["verify"]).success();
    f.tool(&["finish"]).success();
    assert_eq!(
        changesets(&f, &f.publish, "main"),
        [".changeset/upstream-1-9-1.md"]
    );
    assert_eq!(
        changeset_commits(&f, &f.publish, &format!("{base}..main")).len(),
        1
    );
    let text = show(&f, &f.publish, "main", ".changeset/upstream-1-9-1.md");
    assert!(
        text.starts_with(
            "---\n\"@acme/node\": minor\n\"@acme/browser\": minor\n---\n\nTakes upstream 1.9.1.\n"
        ),
        "{text}"
    );
    assert!(
        text.contains("\nFeatures:\n\n- a first line\n- net: a relay\n"),
        "{text}"
    );
    assert!(
        text.contains("\nFixes:\n\n- the first line\n- a crash on start\n"),
        "{text}"
    );
}

#[test]
fn abort_leaves_no_changeset_and_a_repeated_update_writes_the_same_one() {
    let f = fork();
    let env = &f.env;
    minor(&f);
    f.tool(&["start"]).success();
    let wt = env.update_worktree(&f.down);
    let first = fs::read_to_string(wt.join(".changeset/upstream-1-8-0.md")).unwrap();
    assert_eq!(first, MINOR);

    f.tool(&["abort"]).success();
    env.assert_no_update(&f.down);
    assert!(!f.down.join(".changeset").exists());
    assert!(changesets(&f, &f.publish, "main").is_empty());
    assert!(!env.has_rev(&f.down, "refs/heads/git-intake/update"));

    let base = f.tip();
    cycle(&f);
    assert_eq!(
        changesets(&f, &f.publish, "main"),
        [".changeset/upstream-1-8-0.md"]
    );
    assert_eq!(
        show(&f, &f.publish, "main", ".changeset/upstream-1-8-0.md"),
        first
    );
    assert_eq!(
        changeset_commits(&f, &f.publish, &format!("{base}..main")).len(),
        1
    );
}

/// A fork in merge-request mode with `changeset` and `extra` publication
/// settings whose merge request !1, opened by `sync` at the release 1.7.0,
/// was merged.
fn merge_request_fork(extra: &str) -> Fork {
    let f = Fork::merge_request();
    at_releases(&f, PACKAGES);
    if !extra.is_empty() {
        f.reconfigure(
            "via = \"merge-request\"\n",
            &format!("via = \"merge-request\"\n{extra}"),
        );
    }
    release(&f, "v1.7.0", &["feat: the start"]);
    f.tool(&["sync"]).success();
    let first = f.forge().mr(1);
    assert!(
        first
            .description
            .contains("; no changeset: no sync record names a release of it before this update"),
        "{}",
        first.description
    );
    merge_on_fake(&f.env, f.forge(), 1, How::MergeCommit);
    f
}

#[test]
fn the_scheduled_update_writes_the_same_changeset_and_keeps_it_through_a_catch_up() {
    let f = merge_request_fork("");
    let env = &f.env;
    minor(&f);
    let out = stdout(&f.tool(&["sync"]).success());
    assert!(
        out.contains("upstream: wrote the changeset .changeset/upstream-1-8-0.md (minor)"),
        "{out}"
    );
    let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
    assert_eq!(
        changesets(&f, &f.publish, &head),
        [".changeset/upstream-1-8-0.md"]
    );
    assert_eq!(
        show(&f, &f.publish, &head, ".changeset/upstream-1-8-0.md"),
        MINOR
    );
    let mr = f.forge().mr(2);
    assert!(
        mr.description
            .contains("(4 commits, tag v1.8.0); changeset `.changeset/upstream-1-8-0.md` (minor)"),
        "{}",
        mr.description
    );

    // The integration branch moves on: the catch-up merge keeps the one
    // changeset.
    let dir = common::forge(env, &f.publish);
    env.commit(&dir, &[("other.txt", "o\n")], "fork: other work");
    env.git(&dir, &["push", "-q", "origin", "HEAD:main"]);
    let tip = f.tip();
    let out = stdout(&f.tool(&["sync"]).success());
    assert!(!out.contains("wrote the changeset"), "{out}");
    let caught = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
    assert_ne!(caught, head);
    assert!(env.is_ancestor(&f.publish, &tip, &caught));
    assert_eq!(
        changesets(&f, &f.publish, &caught),
        [".changeset/upstream-1-8-0.md"]
    );
    assert_eq!(
        show(&f, &f.publish, &caught, ".changeset/upstream-1-8-0.md"),
        MINOR
    );
    assert_eq!(
        changeset_commits(&f, &f.publish, &format!("{tip}..{caught}")).len(),
        1
    );
}

#[test]
fn a_merge_request_with_its_changeset_untouched_is_replaced() {
    let f = merge_request_fork("replace_after = \"7d\"\n");
    minor(&f);
    f.tool(&["sync"]).success();
    assert_eq!(common::open_number(f.forge()), 2);
    release(&f, "v1.9.0", &["feat: a third"]);
    f.forge().age(2, 8);
    let out = stdout(&f.tool(&["sync"]).success());
    assert!(out.contains("closed the merge request !2"), "{out}");
    assert!(out.contains("opened merge request !3"), "{out}");
    let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
    // The replacement measures from the release the integration branch
    // carries, 1.7.0.
    assert_eq!(
        changesets(&f, &f.publish, &head),
        [".changeset/upstream-1-9-0.md"]
    );
    let text = show(&f, &f.publish, &head, ".changeset/upstream-1-9-0.md");
    assert!(
        text.starts_with(
            "---\n\"@acme/node\": minor\n\"@acme/browser\": minor\n---\n\nTakes upstream 1.9.0.\n"
        ),
        "{text}"
    );
    assert!(text.contains("- a third\n- net: a relay\n"), "{text}");
}

#[test]
fn a_changeset_a_person_edited_keeps_the_merge_request() {
    // A person edits the changeset in a commit of their own, or changes
    // another file in the commit that carries it.
    for (amend, why) in [
        (false, "which is neither a sync merge nor a catch-up merge"),
        (
            true,
            "a changeset commit of 'upstream' that changes more or other than the changeset of the release the \
             update takes",
        ),
    ] {
        let f = merge_request_fork("replace_after = \"7d\"\n");
        let env = &f.env;
        minor(&f);
        f.tool(&["sync"]).success();
        let ci = env.path("person");
        env.git(
            &env.path(""),
            &[
                "clone",
                "-q",
                &f.publish.to_string_lossy(),
                &ci.to_string_lossy(),
            ],
        );
        env.git(&ci, &["checkout", "-q", MERGE_REQUEST_BRANCH]);
        let file = ci.join(".changeset/upstream-1-8-0.md");
        fs::write(&file, MINOR.replace("Takes upstream", "Brings upstream")).unwrap();
        if amend {
            fs::write(ci.join("notes.txt"), "n\n").unwrap();
            env.git(&ci, &["add", "notes.txt"]);
            env.git(&ci, &["commit", "-q", "-a", "--amend", "--no-edit"]);
        } else {
            env.git(
                &ci,
                &["commit", "-q", "-a", "-m", "docs: word the changeset"],
            );
        }
        env.git(&ci, &["push", "-q", "-f", "origin", MERGE_REQUEST_BRANCH]);

        release(&f, "v1.9.0", &["feat: a third"]);
        f.forge().age(2, 8);
        let out = stdout(&f.tool(&["sync"]).success());
        assert!(out.contains(why), "{out}");
        assert_eq!(common::open_number(f.forge()), 2);
    }
}

/// A run can stop after the changeset is committed and before the update
/// records it: `continue` then finds the commit and adds no second one.
#[test]
fn an_update_stopped_after_its_changeset_commit_gets_no_second_one() {
    let f = fork();
    let env = &f.env;
    minor(&f);
    release(&f, "v1.9.0", &["feat: a first line"]);
    f.tool(&["start"]).success();
    let wt = env.update_worktree(&f.down);
    let state = f.down.join(".git/git-intake/state.json");
    let saved = fs::read_to_string(&state).unwrap();
    let mut saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    saved["changesets_due"] = true.into();
    fs::write(&state, serde_json::to_string(&saved).unwrap()).unwrap();
    assert_eq!(
        env.tool_json(&f.down, &["status", "--json"], 0)["update"]["next"],
        "git intake continue"
    );

    f.tool(&["continue"]).success();
    let base = f.tip();
    assert_eq!(
        changeset_commits(&f, &wt, &format!("{base}..HEAD")).len(),
        1
    );
    assert_ne!(
        env.tool_json(&f.down, &["status", "--json"], 0)["update"]["next"],
        "git intake continue"
    );
}

#[test]
fn an_update_stopped_before_its_changeset_gets_it_from_the_command_status_advises() {
    let f = fork();
    let env = &f.env;
    minor(&f);
    // The run stops once the merge is saved, before the changeset commit.
    let hook = f.down.join(".git/hooks/prepare-commit-msg");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        "#!/bin/sh\ngrep -q 'add the changeset' \"$1\" && exit 1\nexit 0\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    f.tool(&["start"]).code(2);
    fs::remove_file(&hook).unwrap();
    let wt = env.update_worktree(&f.down);
    env.git(&wt, &["reset", "-q", "--hard"]);
    assert!(!wt.join(".changeset").exists());

    let mut advised = Vec::new();
    while let Some(next) = env.tool_json(&f.down, &["status", "--json"], 0)["update"]["next"]
        .as_str()
        .map(str::to_string)
    {
        assert!(advised.len() < 4, "{advised:?}");
        let args: Vec<String> = next
            .strip_prefix("git intake ")
            .unwrap_or_else(|| panic!("{next}"))
            .split(' ')
            .map(str::to_string)
            .collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        f.tool(&args).success();
        advised.push(next);
    }
    assert_eq!(
        advised,
        [
            "git intake continue",
            "git intake verify",
            "git intake finish"
        ]
    );
    assert_eq!(
        show(&f, &f.publish, "main", ".changeset/upstream-1-8-0.md"),
        MINOR
    );
}

#[test]
fn an_update_to_the_version_the_downstream_carries_writes_no_changeset() {
    let f = fork();
    minor(&f);
    cycle(&f);
    let base = f.tip();
    // The upstream moves its tag 1.8.0 to a later commit.
    retag(&f, "v1.8.0", "fix: a late fix");
    let out = cycle(&f);
    assert!(
        out.contains("upstream: no changeset written: its last sync record, "),
        "{out}"
    );
    assert!(
        out.contains("already names upstream 1.8.0, so nothing moves"),
        "{out}"
    );
    assert_ne!(f.tip(), base);
    assert!(changeset_commits(&f, &f.publish, &format!("{base}..main")).is_empty());
    assert_eq!(
        show(&f, &f.publish, "main", ".changeset/upstream-1-8-0.md"),
        MINOR
    );
}

#[test]
fn a_merge_request_opened_before_the_setting_says_it_has_no_changeset() {
    let f = Fork::merge_request();
    at_releases(&f, "");
    release(&f, "v1.7.0", &["feat: the start"]);
    f.tool(&["sync"]).success();
    merge_on_fake(&f.env, f.forge(), 1, How::MergeCommit);
    minor(&f);
    f.tool(&["sync"]).success();
    assert!(!f.forge().mr(2).description.contains("changeset"));

    // The setting lands while the merge request is open; the next sync
    // carries the merge request's branch on.
    f.pull();
    f.reconfigure("tags = \"v*\"\n", &format!("tags = \"v*\"\n{PACKAGES}"));
    f.tool(&["sync"]).success();
    let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
    assert!(changesets(&f, &f.publish, &head).is_empty());
    let mr = f.forge().mr(2);
    assert!(
        mr.description.contains(
            "(4 commits, tag v1.8.0); no changeset of this update: the branch has no commit of one, as a \
             branch made before `changeset` was set; write `.changeset/upstream-1-8-0.md` by hand if the \
             branch lacks it and its packages need it"
        ),
        "{}",
        mr.description
    );
}

#[test]
fn an_untouched_merge_request_is_replaced_after_the_packages_changed() {
    let f = merge_request_fork("replace_after = \"7d\"\n");
    minor(&f);
    f.tool(&["sync"]).success();
    f.pull();
    f.reconfigure(PACKAGES, "changeset = [\"@acme/node\"]\n");
    release(&f, "v1.9.0", &["feat: a third"]);
    f.forge().age(2, 8);
    let out = stdout(&f.tool(&["sync"]).success());
    assert!(out.contains("closed the merge request !2"), "{out}");
    let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
    let text = show(&f, &f.publish, &head, ".changeset/upstream-1-9-0.md");
    assert!(
        text.starts_with("---\n\"@acme/node\": minor\n---\n\nTakes upstream 1.9.0.\n"),
        "{text}"
    );
}

#[test]
fn two_upstreams_with_the_setting_get_a_changeset_and_a_commit_each() {
    let m = Mono::new();
    let env = &m.env;
    let config = mono_config(&m.a, &m.b, PUBLISH_BY_PUSH)
        .replace(
            "path = \"apps/a\"\n",
            "path = \"apps/a\"\ntags = \"v*\"\nchangeset = [\"@acme/a\"]\n",
        )
        .replace(
            "path = \"apps/b\"\n",
            "path = \"apps/b\"\ntags = \"v*\"\nchangeset = [\"@acme/b\"]\n",
        );
    m.land(&[(".git-intake.toml", &config)], "mono: changesets");
    let tag = |up: &common::Upstream, tag: &str| {
        env.git(&up.work, &["tag", tag]);
        env.git(&up.work, &["push", "-q", "origin", tag]);
    };
    tag(&m.a, "v1.0.0");
    tag(&m.b, "v1.0.0");
    m.import_all();
    let base = m.tip();

    env.push_upstream(&m.a, &[("a2.txt", "x\n")], "feat: a feature of a");
    tag(&m.a, "v1.1.0");
    env.push_upstream(&m.b, &[("b2.txt", "x\n")], "fix: a fix of b");
    tag(&m.b, "v1.0.1");
    let out = stdout(&m.tool(&["start"]).success());
    assert!(
        out.contains("app-a: wrote the changeset .changeset/app-a-1-1-0.md (minor)"),
        "{out}"
    );
    assert!(
        out.contains("app-b: wrote the changeset .changeset/app-b-1-0-1.md (patch)"),
        "{out}"
    );
    m.tool(&["verify"]).success();
    m.tool(&["finish"]).success();
    let files = lines(&env.git(
        &m.publish,
        &["ls-tree", "-r", "--name-only", "main", "--", ".changeset"],
    ));
    assert_eq!(
        files,
        [".changeset/app-a-1-1-0.md", ".changeset/app-b-1-0-1.md"]
    );
    for (name, file) in [("app-a", "app-a-1-1-0.md"), ("app-b", "app-b-1-0-1.md")] {
        let commits = lines(&env.git(
            &m.publish,
            &[
                "log",
                "--format=%H",
                &format!("--grep=^Intake-Changeset: {name}$"),
                &format!("{base}..main"),
            ],
        ));
        assert_eq!(commits.len(), 1, "{name}");
        let changed = env.git(
            &m.publish,
            &[
                "diff-tree",
                "--no-commit-id",
                "--name-only",
                "-r",
                &commits[0],
            ],
        );
        assert_eq!(changed, format!(".changeset/{file}"));
    }
    let a = env.git(&m.publish, &["show", "main:.changeset/app-a-1-1-0.md"]);
    assert_eq!(
        a,
        "---\n\"@acme/a\": minor\n---\n\nTakes app-a 1.1.0.\n\nFeatures:\n\n- a feature of a"
    );
}
