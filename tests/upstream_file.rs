//! The upstream file: the file an upstream's `record` names, which says what
//! the code contains of that upstream.

mod common;

use std::fs;
use std::path::Path;

use common::forge::branch_tip;
use common::{
    Fork, How, MERGE_REQUEST_BRANCH, Mono, PUBLISH_BY_PUSH, merge_on_fake, mono_config, stderr,
    stdout,
};
use predicates::str::contains;

const FILE: &str = ".cutwater/upstream.toml";
const RELEASE: &str = "\n[release]\nupstream = \"upstream\"\ntags = \"v*\"\n";
/// The setting, in the table of the one upstream, the last of the
/// configuration.
const RECORD: &str = "record = { file = \".cutwater/upstream.toml\", releases = \"v*\" }\n";

/// Tags `commit` of the upstream as `tag` and pushes the tag.
fn tag(f: &Fork, tag: &str, commit: &str) {
    f.env.git(&f.up.work, &["tag", tag, commit]);
    f.env.git(&f.up.work, &["push", "-q", "origin", tag]);
}

/// Pushes one upstream commit that adds `name`; returns it.
fn upstream(f: &Fork, name: &str) -> String {
    f.env
        .push_upstream(&f.up, &[(name, "x\n")], &format!("feat: {name}"))
}

/// Appends `text` to the committed configuration and publishes it.
fn append_config(f: &Fork, text: &str) {
    f.pull();
    let path = f.down.join(".git-intake.toml");
    let cfg = fs::read_to_string(&path).unwrap() + text;
    f.land(&[(".git-intake.toml", &cfg)], "fork: the release settings");
}

/// Makes `f` keep the file, with the upstream's initial commit released
/// as `v0.11.0`: the setting and the file land in one commit.
fn keeping(f: Fork) -> Fork {
    let initial = f.env.rev(&f.up.work, "HEAD");
    tag(&f, "v0.11.0", &initial);
    adopt(&f);
    f
}

fn adopt(f: &Fork) {
    f.pull();
    let path = f.down.join(".git-intake.toml");
    let cfg = fs::read_to_string(&path).unwrap() + RECORD + RELEASE;
    fs::write(&path, cfg).unwrap();
    f.tool(&["record"]).success();
    f.land(&[], "fork: keep the upstream file");
}

/// The file `path` at `rev` in `repo`, as committed.
fn show(f: &Fork, repo: &Path, rev: &str, path: &str) -> String {
    let out = f.env.git_output(repo, &["show", &format!("{rev}:{path}")]);
    assert!(out.status.success(), "{rev}:{path}");
    String::from_utf8(out.stdout).unwrap()
}

/// What the file at `rev` of `repo` says: the release's version, tag and
/// commit, and the state taken beyond it, its commit and tag.
type Said = (String, String, String, Option<(String, Option<String>)>);

fn said(f: &Fork, repo: &Path, rev: &str) -> Said {
    let doc: toml::Table = toml::from_str(&show(f, repo, rev, FILE)).unwrap();
    assert_eq!(doc["name"].as_str(), Some("upstream"));
    let text = |t: &toml::Value, key: &str| t.get(key).and_then(|v| v.as_str()).map(String::from);
    let release = &doc["release"];
    (
        text(release, "version").unwrap(),
        text(release, "tag").unwrap(),
        text(release, "commit").unwrap(),
        doc.get("taken")
            .map(|t| (text(t, "commit").unwrap(), text(t, "tag"))),
    )
}

fn at_release(version: &str, commit: &str) -> Said {
    (version.into(), format!("v{version}"), commit.into(), None)
}

fn beyond(version: &str, commit: &str, taken: &str, tag: Option<&str>) -> Said {
    (
        version.into(),
        format!("v{version}"),
        commit.into(),
        Some((taken.into(), tag.map(String::from))),
    )
}

/// The base a release tool computes from the file: the next patch.
fn base(said: &Said) -> String {
    let v = semver::Version::parse(&said.0).unwrap();
    format!("{}.{}.{}", v.major, v.minor, v.patch + 1)
}

/// `release next` gives the base the file at the integration tip gives.
fn assert_same_base(f: &Fork) {
    let doc = f.env.tool_json(&f.down, &["release", "next", "--json"], 0);
    assert_eq!(doc["base"], base(&said(f, &f.publish, "main")).as_str());
}

fn cycle(f: &Fork) -> String {
    let out = stdout(&f.tool(&["start"]).success());
    f.tool(&["verify"]).success();
    f.tool(&["finish"]).success();
    f.env.assert_no_update(&f.down);
    f.pull();
    out
}

/// The commits of `range` in `repo` that carry the file.
fn file_commits(f: &Fork, repo: &Path, range: &str) -> usize {
    f.env
        .git(
            repo,
            &[
                "log",
                "--format=%H",
                "--grep=^sync(upstream): record upstream ",
                range,
            ],
        )
        .lines()
        .count()
}

/// Commits `files` on `main` through another clone and pushes them.
fn other_lands(f: &Fork, files: &[(&str, &str)], message: &str) -> String {
    let dir = common::forge(&f.env, &f.publish);
    f.env.git(&dir, &["fetch", "-q", "origin"]);
    f.env
        .git(&dir, &["checkout", "-q", "--detach", "origin/main"]);
    let c = f.env.commit(&dir, files, message);
    f.env.git(&dir, &["push", "-q", "origin", "HEAD:main"]);
    c
}

/// Commits `files` on the merge request's branch, as a person does.
fn on_branch(f: &Fork, files: &[(&str, &str)], message: &str) -> String {
    let dir = common::forge(&f.env, &f.publish);
    f.env.git(&dir, &["fetch", "-q", "origin"]);
    let branch = format!("origin/{MERGE_REQUEST_BRANCH}");
    f.env.git(&dir, &["checkout", "-q", "--detach", &branch]);
    let c = f.env.commit(&dir, files, message);
    let to = format!("HEAD:{MERGE_REQUEST_BRANCH}");
    f.env.git(&dir, &["push", "-q", "origin", &to]);
    c
}

#[test]
fn a_repository_starts_with_the_file_the_command_writes() {
    let f = Fork::new();
    let initial = f.env.rev(&f.up.work, "HEAD");
    tag(&f, "v0.11.0", &initial);
    // Without the setting there is nothing to write or check.
    for args in [&["record"][..], &["record", "--check"]] {
        let err = stderr(&f.tool(args).code(2));
        assert!(
            err.contains("no upstream in the .git-intake.toml at"),
            "{err}"
        );
    }
    // The setting need not be committed before the file is.
    let path = f.down.join(".git-intake.toml");
    let cfg = fs::read_to_string(&path).unwrap() + RECORD + RELEASE;
    fs::write(&path, cfg).unwrap();
    let out = stdout(&f.tool(&["record"]).success());
    assert!(
        out.contains("wrote .cutwater/upstream.toml: upstream 0.11.0 (v0.11.0)"),
        "{out}"
    );
    let text = fs::read_to_string(f.down.join(FILE)).unwrap();
    assert_eq!(
        text,
        format!(
            "# What the code contains of upstream, kept by git intake: every update writes this file\n\
             # anew, and so does `git intake record`.\n\
             name = \"upstream\"\n\n\
             # The newest release of upstream that the code contains.\n\
             [release]\nversion = \"0.11.0\"\ntag = \"v0.11.0\"\ncommit = \"{initial}\"\n"
        )
    );
    f.land(&[], "fork: keep the upstream file");
    f.tool(&["record", "--check"]).success();
    let out = stdout(&f.tool(&["record"]).success());
    assert!(out.contains("is up to date"), "{out}");
    assert_eq!(f.env.git(&f.down, &["status", "--porcelain"]), "");
    assert_same_base(&f);
}

#[test]
fn a_code_without_a_release_of_the_upstream_gets_no_file() {
    let f = Fork::new();
    append_config(&f, RECORD);
    let err = stderr(&f.tool(&["record"]).code(2));
    assert!(
        err.contains("contains no release of upstream 'upstream'"),
        "{err}"
    );
    assert!(!f.down.join(FILE).exists());
}

#[test]
fn an_update_by_push_carries_the_file() {
    let f = keeping(Fork::new());
    // Beyond the release, to a commit no tag names.
    let one = upstream(&f, "one.txt");
    let initial = said(&f, &f.publish, "main").2;
    let from = f.tip();
    let out = cycle(&f);
    assert!(
        out.contains("upstream: recorded 0.11.0 (v0.11.0), taken up to"),
        "{out}"
    );
    assert_eq!(
        said(&f, &f.publish, "main"),
        beyond("0.11.0", &initial, &one, None)
    );
    assert_eq!(file_commits(&f, &f.publish, &format!("{from}..main")), 1);
    assert_same_base(&f);

    // To a release.
    let two = upstream(&f, "two.txt");
    tag(&f, "v0.12.0", &two);
    cycle(&f);
    assert_eq!(said(&f, &f.publish, "main"), at_release("0.12.0", &two));
    assert_same_base(&f);
    f.tool(&["record", "--check"]).success();

    // To a prerelease, which is no release.
    let three = upstream(&f, "three.txt");
    tag(&f, "v0.12.1-rc.1", &three);
    cycle(&f);
    assert_eq!(
        said(&f, &f.publish, "main"),
        beyond("0.12.0", &two, &three, Some("v0.12.1-rc.1"))
    );
    assert_same_base(&f);
}

#[test]
fn without_the_setting_an_update_writes_no_file() {
    let f = Fork::new();
    let initial = f.env.rev(&f.up.work, "HEAD");
    tag(&f, "v0.11.0", &initial);
    append_config(&f, RELEASE);
    upstream(&f, "one.txt");
    let out = cycle(&f);
    assert!(!out.contains("record"), "{out}");
    assert!(!f.env.has_rev(&f.publish, &format!("main:{FILE}")));
    assert_eq!(file_commits(&f, &f.publish, "main"), 0);
}

#[test]
fn a_release_tagged_on_a_contained_commit_is_recorded_by_the_next_update() {
    let f = keeping(Fork::new());
    let one = upstream(&f, "one.txt");
    cycle(&f);
    tag(&f, "v0.12.0", &one);
    // The file is what the last update left, which is no mistake.
    let out = stdout(&f.tool(&["record", "--check"]).success());
    assert!(
        out.contains(
            "'upstream' tagged its release 0.12.0 (v0.12.0) at a commit the code already contained"
        ),
        "{out}"
    );
    // Nothing to take, so nothing is written.
    f.tool(&["start"]).success();
    f.env.assert_no_update(&f.down);
    let two = upstream(&f, "two.txt");
    cycle(&f);
    assert_eq!(
        said(&f, &f.publish, "main"),
        beyond("0.12.0", &one, &two, None)
    );
    assert_same_base(&f);
}

#[test]
fn the_command_records_a_late_release_sooner() {
    let f = keeping(Fork::new());
    let one = upstream(&f, "one.txt");
    cycle(&f);
    tag(&f, "v0.12.0", &one);
    f.tool(&["record"]).success();
    f.land(&[], "chore: record upstream 0.12.0");
    assert_eq!(said(&f, &f.publish, "main"), at_release("0.12.0", &one));
    assert_same_base(&f);
}

#[test]
fn an_upstream_file_that_does_not_match_the_code_fails_the_check() {
    let f = keeping(Fork::new());
    let one = upstream(&f, "one.txt");
    cycle(&f);
    let right = fs::read_to_string(f.down.join(FILE)).unwrap();
    let initial = said(&f, &f.publish, "main").2;
    let ahead = upstream(&f, "ahead.txt");
    tag(&f, "v0.12.0", &ahead);
    // Known here, but not in the code.
    f.env.git(&f.down, &["fetch", "-q", &f.up.url(), "main"]);
    let taken = format!(
        "\n# How far the code was taken from upstream, beyond that release.\n[taken]\ncommit = \"{one}\"\n"
    );
    assert!(right.ends_with(&taken), "{right}");
    for (text, why) in [
        // An update that forgot the file.
        (right.replace(&taken, ""), "was taken from 'upstream' up to"),
        (
            right.replace(&one, &ahead),
            "was taken from 'upstream' up to",
        ),
        // A release the code does not contain, by its commit or by its
        // number alone.
        (
            right.replace("0.11.0", "0.12.0").replace(&initial, &ahead),
            "contains is 0.11.0",
        ),
        (right.replace("0.11.0", "0.12.0"), "contains is 0.11.0"),
        (
            right.replace(&initial, &one),
            "as the commit of the release",
        ),
        (right.replace("\"0.11.0\"", "\"0.10.0\""), "0.10.0"),
        (
            right.replace("name = \"upstream\"", "name = \"other\""),
            "other",
        ),
        ("name = 1\n".to_string(), "invalid"),
    ] {
        assert_ne!(text, right);
        f.env.commit(&f.down, &[(FILE, &text)], "fork: spoil it");
        let out = stdout(&f.tool(&["record", "--check"]).code(1));
        assert!(out.contains(why), "{why}: {out}\n{text}");
        assert!(out.contains("run `git intake record`"), "{out}");
        f.tool(&["record"]).success();
        assert_eq!(fs::read_to_string(f.down.join(FILE)).unwrap(), right);
        f.env.commit(&f.down, &[], "fork: right again");
        f.tool(&["record", "--check"]).success();
    }
    // A person's comment is no mistake.
    let text = format!("# mine\n{right}");
    f.env.commit(&f.down, &[(FILE, &text)], "fork: a comment");
    f.tool(&["record", "--check"]).success();
    f.env.git(&f.down, &["rm", "-q", FILE]);
    f.env.git(&f.down, &["commit", "-q", "-m", "fork: gone"]);
    let out = stdout(&f.tool(&["record", "--check"]).code(1));
    assert!(out.contains("no .cutwater/upstream.toml"), "{out}");
}

#[test]
fn a_release_merged_without_the_tool_fails_the_check() {
    let f = keeping(Fork::new());
    upstream(&f, "zero.txt");
    cycle(&f);
    let one = upstream(&f, "one.txt");
    tag(&f, "v0.12.0", &one);
    f.env.git(
        &f.down,
        &[
            "pull",
            "-q",
            "--no-rebase",
            "--no-edit",
            &f.up.url(),
            "main",
        ],
    );
    let out = stdout(&f.tool(&["record", "--check"]).code(1));
    assert!(out.contains("contains is 0.12.0 (v0.12.0)"), "{out}");
    f.tool(&["record"]).success();
    f.land(&[], "fork: the file");
    f.tool(&["record", "--check"]).success();
    assert_eq!(said(&f, &f.publish, "main"), at_release("0.12.0", &one));
    assert_same_base(&f);
}

#[test]
fn verify_refuses_an_update_whose_file_was_changed() {
    let f = keeping(Fork::new());
    upstream(&f, "one.txt");
    f.tool(&["start"]).success();
    let wt = f.env.update_worktree(&f.down);
    let old = show(&f, &f.publish, "main", FILE);
    f.env.commit(&wt, &[(FILE, &old)], "fork: the old file");
    let out = stdout(&f.tool(&["verify"]).code(1));
    assert!(out.contains("FAILED   .cutwater/upstream.toml"), "{out}");
    f.tool(&["finish"]).code(2);
    // The command repairs it there.
    f.env.tool(&wt, &["record"]).success();
    f.env.commit(&wt, &[], "fork: the file");
    f.tool(&["verify"]).success();
    f.tool(&["finish"]).success();
    f.pull();
    f.tool(&["record", "--check"]).success();
}

#[test]
fn an_update_resolved_by_a_person_carries_the_file() {
    let f = keeping(Fork::new());
    f.land(&[("app.txt", "fork\ntwo\nthree\n")], "fork: change");
    let c = f.env.push_upstream(
        &f.up,
        &[("app.txt", "upstream\ntwo\nthree\n")],
        "fix: the first line",
    );
    tag(&f, "v0.12.0", &c);
    f.tool(&["start"]).code(1);
    let wt = f.env.update_worktree(&f.down);
    fs::write(wt.join("app.txt"), "both\ntwo\nthree\n").unwrap();
    f.env.git(&wt, &["add", "app.txt"]);
    f.tool(&["continue"]).success();
    let out = stdout(&f.tool(&["continue"]).success());
    assert!(!out.contains("recorded"), "{out}");
    f.tool(&["verify"]).success();
    f.tool(&["finish"]).success();
    assert_eq!(said(&f, &f.publish, "main"), at_release("0.12.0", &c));
}

#[test]
fn an_update_stopped_before_its_file_gets_it_from_the_command_status_advises() {
    let f = keeping(Fork::new());
    let one = upstream(&f, "one.txt");
    // The run stops once the merge is saved, before the file's commit.
    let hook = f.down.join(".git/hooks/prepare-commit-msg");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(
        &hook,
        "#!/bin/sh\ngrep -q 'record upstream' \"$1\" && exit 1\nexit 0\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    f.tool(&["start"]).code(2);
    fs::remove_file(&hook).unwrap();
    let next = || f.env.tool_json(&f.down, &["status", "--json"], 0)["update"]["next"].clone();
    assert_eq!(next(), "git intake continue");
    for args in [&["verify"], &["finish"]] {
        f.tool(args)
            .code(2)
            .stderr(contains("run `git intake continue`"));
    }
    f.tool(&["continue"]).success();
    assert_eq!(next(), "git intake verify");
    f.tool(&["verify"]).success();
    f.tool(&["finish"]).success();
    assert_eq!(said(&f, &f.publish, "main").3, Some((one, None)));
}

/// The setting and the file land while an update without them is under way:
/// the catch-up brings the file of the state before the update.
#[test]
fn a_catch_up_by_finish_brings_the_file_up_to_date() {
    for conflict in [false, true] {
        let f = Fork::new();
        let env = &f.env;
        let initial = env.rev(&f.up.work, "HEAD");
        tag(&f, "v0.11.0", &initial);
        let one = env.push_upstream(
            &f.up,
            &[("one.txt", "x\n"), ("both.txt", "up\n")],
            "feat: one",
        );
        f.tool(&["start"]).success();
        f.tool(&["verify"]).success();
        adopt(&f);
        if conflict {
            f.land(&[("both.txt", "fork\n")], "fork: the same file");
            f.tool(&["finish"]).code(1);
            let wt = env.update_worktree(&f.down);
            fs::write(wt.join("both.txt"), "both\n").unwrap();
            env.git(&wt, &["add", "both.txt"]);
            f.tool(&["continue"]).success();
            assert_eq!(
                env.tool_json(&f.down, &["status", "--json"], 0)["update"]["next"],
                "git intake finish"
            );
        }
        let out = stdout(&f.tool(&["finish"]).success());
        assert!(out.contains("verified"), "{out}");
        env.assert_no_update(&f.down);
        assert_eq!(
            said(&f, &f.publish, "main"),
            beyond("0.11.0", &initial, &one, None)
        );
        assert_same_base(&f);
    }
}

#[test]
fn a_scheduled_update_carries_the_file_and_says_so() {
    let f = keeping(Fork::merge_request());
    let one = upstream(&f, "one.txt");
    tag(&f, "v0.12.0", &one);
    let two = upstream(&f, "two.txt");
    f.tool(&["sync"]).success();
    let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
    let right = beyond("0.12.0", &one, &two, None);
    assert_eq!(said(&f, &f.publish, &head), right);
    let mr = f.forge().mr(1);
    assert!(
        mr.description
            .contains("records upstream 0.12.0 (v0.12.0), taken up to"),
        "{}",
        mr.description
    );
    // `main` moves: the catch-up keeps the one commit.
    other_lands(&f, &[("other.txt", "o\n")], "fork: other work");
    f.tool(&["sync"]).success();
    let caught = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
    assert_ne!(caught, head);
    assert_eq!(said(&f, &f.publish, &caught), right);
    assert_eq!(file_commits(&f, &f.publish, &format!("main..{caught}")), 1);
    merge_on_fake(&f.env, f.forge(), 1, How::MergeCommit);
    assert_eq!(said(&f, &f.publish, "main"), right);
    f.pull();
    f.tool(&["record", "--check"]).success();
    assert_same_base(&f);
}

#[test]
fn an_update_finished_as_a_merge_request_carries_the_file() {
    let f = keeping(Fork::merge_request());
    let one = upstream(&f, "one.txt");
    f.tool(&["start"]).success();
    other_lands(&f, &[("other.txt", "o\n")], "fork: other work");
    f.tool(&["finish"]).success();
    f.tool(&["land", "--poll", "0", "--timeout", "120"])
        .success();
    assert_eq!(said(&f, &f.publish, "main").3, Some((one, None)));
}

/// An update opened before the repository kept the file gets it with the
/// catch-up that brings the setting.
#[test]
fn an_open_merge_request_gets_the_file_once_main_keeps_one() {
    let f = Fork::merge_request();
    let initial = f.env.rev(&f.up.work, "HEAD");
    tag(&f, "v0.11.0", &initial);
    let one = upstream(&f, "one.txt");
    f.tool(&["sync"]).success();
    adopt(&f);
    f.tool(&["sync"]).success();
    let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
    assert_eq!(
        said(&f, &f.publish, &head),
        beyond("0.11.0", &initial, &one, None)
    );
}

/// `main` records a late release while an update is open: both change the
/// same lines of a file the tool writes, which stops nobody.
#[test]
fn an_upstream_file_changed_on_both_sides_is_no_conflict() {
    let f = keeping(Fork::merge_request());
    let env = &f.env;
    let one = upstream(&f, "one.txt");
    f.tool(&["sync"]).success();
    f.tool(&["land", "--poll", "0", "--timeout", "120"])
        .success();
    let two = upstream(&f, "two.txt");
    f.tool(&["sync"]).success();
    tag(&f, "v0.12.0", &one);
    f.pull();
    f.tool(&["record"]).success();
    f.land(&[], "chore: record upstream 0.12.0");
    assert_eq!(said(&f, &f.publish, "main"), at_release("0.12.0", &one));
    f.tool(&["sync"]).success();
    env.assert_no_update(&f.down);
    let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
    let right = beyond("0.12.0", &one, &two, None);
    assert_eq!(said(&f, &f.publish, &head), right);
    assert!(env.is_ancestor(&f.publish, "main", &head));
    assert!(!show(&f, &f.publish, &head, FILE).contains("<<<<"));
}

/// The file with another release, by its version and tag; `commit` moves with
/// them when given.
fn with_release(text: &str, version: &str, commit: Option<&str>) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut in_release = false;
    for line in text.lines() {
        if line.starts_with('[') {
            in_release = line == "[release]";
        }
        out.push(match line.split_once(" = ") {
            Some(("version", _)) if in_release => format!("version = \"{version}\""),
            Some(("tag", _)) if in_release => format!("tag = \"v{version}\""),
            Some(("commit", _)) if in_release && commit.is_some() => {
                format!("commit = \"{}\"", commit.unwrap())
            }
            _ => line.to_string(),
        });
    }
    out.join("\n") + "\n"
}

/// The head of an open merge request with a file that `spoil` says is wrong:
/// the forge's update button merges `main` with its older file into the
/// branch, or a person edits the file there: the head contains `main`, and
/// what it names would land as it is. A base that is too high can never be
/// lowered once builds of it are installed.
fn assert_never_lands(spoil: &str) {
    for by_land in [false, true] {
        let f = keeping(Fork::merge_request());
        let initial = said(&f, &f.publish, "main").2;
        let one = upstream(&f, "one.txt");
        tag(&f, "v0.12.0", &one);
        let two = upstream(&f, "two.txt");
        f.tool(&["sync"]).success();
        let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
        let right = show(&f, &f.publish, &head, FILE);
        let text = match spoil {
            "old" => show(&f, &f.publish, "main", FILE),
            "too high" => with_release(&right, "0.99.0", None),
            _ => with_release(&right, "0.11.0", Some(&initial)),
        };
        let spoiled = on_branch(&f, &[(FILE, &text)], "fork: by hand");
        // The pipeline of that head refuses it. One lowered to what `main`
        // names reads like a release the upstream tagged later, which is named.
        f.env.git(
            &f.down,
            &["fetch", "-q", "origin", MERGE_REQUEST_BRANCH, "main"],
        );
        f.env
            .git(&f.down, &["checkout", "-q", "--detach", &spoiled]);
        let check = f.tool(&["record", "--check"]);
        match spoil {
            "lowered" => check
                .success()
                .stdout(contains("tagged its release 0.12.0")),
            _ => check.code(1),
        };
        f.env.git(&f.down, &["checkout", "-q", "main"]);
        let out = if by_land {
            stdout(
                &f.tool(&["land", "--poll", "0", "--timeout", "120"])
                    .success(),
            )
        } else {
            stdout(&f.tool(&["sync"]).success())
        };
        assert!(out.contains("cannot land as it is"), "{spoil}: {out}");
        assert!(!out.contains("moved to"), "{out}");
        let rev = if by_land {
            "main".to_string()
        } else {
            branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap()
        };
        assert!(f.env.is_ancestor(&f.publish, &spoiled, &rev));
        assert_eq!(
            said(&f, &f.publish, &rev),
            beyond("0.12.0", &one, &two, None),
            "{spoil}"
        );
        if !by_land {
            f.tool(&["sync"])
                .success()
                .stdout(contains("the update waits for"));
        }
    }
}

#[test]
fn an_old_file_of_an_open_merge_request_never_lands() {
    assert_never_lands("old");
}

#[test]
fn a_base_above_the_upstream_never_lands() {
    assert_never_lands("too high");
}

#[test]
fn a_lowered_file_of_an_open_merge_request_never_lands() {
    assert_never_lands("lowered");
}

#[test]
fn nothing_lands_while_the_tags_of_the_upstream_cannot_be_read() {
    let f = keeping(Fork::merge_request());
    upstream(&f, "one.txt");
    f.tool(&["sync"]).success();
    let main = f.tip();
    let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH);
    let away = f.env.path("away.git");
    fs::rename(&f.up.bare, &away).unwrap();
    for args in [
        &["sync"][..],
        &["land", "--poll", "0", "--timeout", "120"],
        &["record", "--check"],
    ] {
        let err = stderr(&f.tool(args).code(2));
        assert!(err.contains("cannot list the tags of"), "{args:?}: {err}");
    }
    assert_eq!(f.tip(), main);
    assert_eq!(branch_tip(&f.publish, MERGE_REQUEST_BRANCH), head);
    fs::rename(&away, &f.up.bare).unwrap();
    f.tool(&["land", "--poll", "0", "--timeout", "120"])
        .success();
    assert_ne!(f.tip(), main);
}

/// A file lowered below what `main` names is refused. Once it has landed all
/// the same, it is what `main` names, and the next update corrects it.
#[test]
fn a_file_lowered_below_main_fails_the_check() {
    let f = keeping(Fork::new());
    let initial = said(&f, &f.publish, "main").2;
    let one = upstream(&f, "one.txt");
    tag(&f, "v0.12.0", &one);
    let two = upstream(&f, "two.txt");
    cycle(&f);
    let right = fs::read_to_string(f.down.join(FILE)).unwrap();
    let lowered = with_release(&right, "0.11.0", Some(&initial));
    f.env
        .commit(&f.down, &[(FILE, &lowered)], "fork: lower the file");
    let out = stdout(&f.tool(&["record", "--check"]).code(1));
    assert!(out.contains("contains is 0.12.0 (v0.12.0)"), "{out}");
    f.land(&[], "fork: land it");
    f.tool(&["record", "--check"])
        .success()
        .stdout(contains("tagged its release 0.12.0"));
    let three = upstream(&f, "three.txt");
    cycle(&f);
    assert_ne!(two, three);
    assert_eq!(
        said(&f, &f.publish, "main"),
        beyond("0.12.0", &one, &three, None)
    );
}

/// Deletes the upstream's tag `tag`, or moves it to `to`.
fn retag(f: &Fork, tag: &str, to: Option<&str>) {
    let full = format!("refs/tags/{tag}");
    match to {
        Some(to) => f.env.git(&f.up.bare, &["update-ref", &full, to]),
        None => f.env.git(&f.up.bare, &["update-ref", "-d", &full]),
    };
}

/// The upstream moves the tag of a recorded release, or deletes it. Builds
/// with the base are out, so that never lowers it, and fails no pipeline.
fn assert_not_lowered(to: &str) {
    let f = keeping(Fork::new());
    let initial = said(&f, &f.publish, "main").2;
    let one = upstream(&f, "one.txt");
    tag(&f, "v0.12.0", &one);
    cycle(&f);
    let two = upstream(&f, "two.txt");
    let message = match to {
        "nowhere" => {
            retag(&f, "v0.12.0", None);
            "'upstream' has no tag v0.12.0, which the file names at"
        }
        "ahead" => {
            retag(&f, "v0.12.0", Some(&two));
            "'upstream' moved its tag v0.12.0 from"
        }
        _ => {
            retag(&f, "v0.12.0", Some(&initial));
            "'upstream' moved its tag v0.12.0 from"
        }
    };
    let out = stdout(&f.tool(&["record", "--check"]).success());
    assert!(out.contains("matches the code"), "{to}: {out}");
    assert!(out.contains(message), "{to}: {out}");
    assert!(out.contains("still contains its commit"), "{to}: {out}");
    let out = stdout(&f.tool(&["record"]).success());
    assert!(out.contains("is up to date"), "{to}: {out}");
    assert!(out.contains(message), "{to}: {out}");
    // The next update keeps it, also one that takes in the commit the tag
    // moved to: that one is only how far the code was taken.
    let out = cycle(&f);
    assert!(out.contains(message), "{to}: {out}");
    assert_eq!(
        said(&f, &f.publish, "main"),
        beyond("0.12.0", &one, &two, (to == "ahead").then_some("v0.12.0")),
        "{to}"
    );
    f.tool(&["record", "--check"]).success();
    // A newer release takes its place.
    let three = upstream(&f, "three.txt");
    tag(&f, "v0.13.0", &three);
    cycle(&f);
    assert_eq!(said(&f, &f.publish, "main"), at_release("0.13.0", &three));
}

#[test]
fn a_tag_the_upstream_deletes_does_not_lower_the_file() {
    assert_not_lowered("nowhere");
}

#[test]
fn a_tag_the_upstream_moves_ahead_does_not_lower_the_file() {
    assert_not_lowered("ahead");
}

#[test]
fn a_tag_the_upstream_moves_back_does_not_lower_the_file() {
    assert_not_lowered("back");
}

/// Runs the tool with the merge request's branch checked out.
fn on_head(f: &Fork, args: &[&str]) -> assert_cmd::assert::Assert {
    let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
    f.env
        .git(&f.down, &["fetch", "-q", "origin", MERGE_REQUEST_BRANCH]);
    f.env.git(&f.down, &["checkout", "-q", "--detach", &head]);
    let out = f.tool(args);
    f.env.git(&f.down, &["checkout", "-q", "main"]);
    out
}

fn land(f: &Fork) -> String {
    stdout(
        &f.tool(&["land", "--poll", "0", "--timeout", "120"])
            .success(),
    )
}

/// The upstream tags a release by mistake and withdraws it while the update
/// is open: no build has its version yet, so it does not land, though the
/// tool itself recorded it.
#[test]
fn a_tag_withdrawn_while_the_update_is_open_never_lands() {
    for by_land in [false, true] {
        let f = keeping(Fork::merge_request());
        let initial = said(&f, &f.publish, "main").2;
        let one = upstream(&f, "one.txt");
        tag(&f, "v12.0.0", &one);
        f.tool(&["sync"]).success();
        let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
        assert_eq!(said(&f, &f.publish, &head), at_release("12.0.0", &one));
        retag(&f, "v12.0.0", None);
        let out = stdout(&on_head(&f, &["record", "--check"]).code(1));
        assert!(out.contains("contains is 0.11.0"), "{out}");
        // How far the code was taken keeps the tag its sync record names.
        let right = beyond("0.11.0", &initial, &one, Some("v12.0.0"));
        if !by_land {
            f.tool(&["sync"]).success();
            let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
            assert_eq!(said(&f, &f.publish, &head), right);
            assert_eq!(file_commits(&f, &f.publish, &format!("main..{head}")), 2);
            let waits = || {
                f.tool(&["sync"])
                    .success()
                    .stdout(contains("the update waits for"));
            };
            waits();
            // The tag comes back: that fails no pipeline, and one commit
            // records it again.
            retag(&f, "v12.0.0", Some(&one));
            on_head(&f, &["record", "--check"])
                .success()
                .stdout(contains("tagged its release 12.0.0"));
            f.tool(&["sync"]).success();
            let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
            assert_eq!(said(&f, &f.publish, &head), at_release("12.0.0", &one));
            waits();
            retag(&f, "v12.0.0", None);
        }
        land(&f);
        assert_eq!(said(&f, &f.publish, "main"), right);
    }
}

/// The withdrawn release was the first one: the file goes with it.
#[test]
fn the_first_release_withdrawn_takes_the_file_with_it() {
    let f = Fork::merge_request();
    append_config(&f, RECORD);
    let one = upstream(&f, "one.txt");
    tag(&f, "v0.12.0", &one);
    f.tool(&["sync"]).success();
    let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
    assert_eq!(said(&f, &f.publish, &head), at_release("0.12.0", &one));
    retag(&f, "v0.12.0", None);
    let out = stdout(&f.tool(&["sync"]).success());
    assert!(out.contains("removed .cutwater/upstream.toml"), "{out}");
    f.tool(&["sync"])
        .success()
        .stdout(contains("the update waits for"));
    land(&f);
    assert!(f.env.has_rev(&f.publish, "main:one.txt"));
    assert!(!f.env.has_rev(&f.publish, &format!("main:{FILE}")));
}

/// In push mode the tag goes after the checks ran, or while they run.
#[test]
fn a_tag_withdrawn_before_finish_never_lands() {
    for during in [false, true] {
        let f = keeping(Fork::with_checks(&[(
            "hook",
            "[ ! -f \"$HOME/hook\" ] || sh \"$HOME/hook\"",
        )]));
        let initial = said(&f, &f.publish, "main").2;
        let one = upstream(&f, "one.txt");
        tag(&f, "v12.0.0", &one);
        f.tool(&["start"]).success();
        f.tool(&["verify"]).success();
        if during {
            let hook = format!(
                "git --git-dir='{}' update-ref -d refs/tags/v12.0.0\n",
                f.up.bare.display()
            );
            fs::write(f.env.path("home/hook"), hook).unwrap();
            other_lands(&f, &[("other.txt", "o\n")], "fork: other work");
            let out = stdout(&f.tool(&["finish"]).code(1));
            assert!(
                out.contains("while the update was verified; nothing was pushed"),
                "{out}"
            );
        } else {
            retag(&f, "v12.0.0", None);
        }
        let out = stdout(&f.tool(&["finish"]).success());
        assert!(out.contains("recorded 0.11.0 (v0.11.0)"), "{out}");
        assert!(out.contains("passed   hook"), "{out}");
        assert_eq!(
            said(&f, &f.publish, "main"),
            beyond("0.11.0", &initial, &one, Some("v12.0.0"))
        );
    }
}

/// The configuration committed at `rev`, with `from` replaced by `to`.
fn config_with(f: &Fork, rev: &str, from: &str, to: &str) -> String {
    let text = show(f, &f.publish, rev, ".git-intake.toml");
    assert!(text.contains(from), "{text}");
    text.replace(from, to)
}

/// A file that names the release 0.99.0, which the upstream never tagged, at
/// `commit`.
fn invented(commit: &str) -> String {
    format!(
        "name = \"upstream\"\n[release]\nversion = \"0.99.0\"\ntag = \"v0.99.0\"\ncommit = \"{commit}\"\n"
    )
}

/// The setting is on the branch alone: `main` keeps no file yet, and what the
/// branch brings lands with it.
#[test]
fn a_file_whose_setting_comes_with_the_branch_is_compared() {
    for by_land in [false, true] {
        let f = Fork::merge_request();
        let initial = f.env.rev(&f.up.work, "HEAD");
        tag(&f, "v0.11.0", &initial);
        let one = upstream(&f, "one.txt");
        tag(&f, "v0.12.0", &one);
        f.tool(&["sync"]).success();
        let mode = "mode = \"follow\"\n";
        let config = config_with(&f, "main", mode, &format!("{mode}{RECORD}"));
        on_branch(
            &f,
            &[(".git-intake.toml", &config), (FILE, &invented(&initial))],
            "fork: keep the upstream file",
        );
        let rev = if by_land {
            land(&f);
            "main".to_string()
        } else {
            f.tool(&["sync"]).success();
            branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap()
        };
        assert_eq!(said(&f, &f.publish, &rev), at_release("0.12.0", &one));
        if !by_land {
            f.tool(&["sync"])
                .success()
                .stdout(contains("the update waits for"));
        }
    }
}

#[test]
fn verify_compares_a_file_whose_setting_comes_with_the_update() {
    let f = Fork::new();
    let initial = f.env.rev(&f.up.work, "HEAD");
    tag(&f, "v0.11.0", &initial);
    let one = upstream(&f, "one.txt");
    tag(&f, "v0.12.0", &one);
    f.tool(&["start"]).success();
    let wt = f.env.update_worktree(&f.down);
    let config = show(&f, &f.publish, "main", ".git-intake.toml") + RECORD;
    f.env.commit(
        &wt,
        &[(".git-intake.toml", &config), (FILE, &invented(&initial))],
        "fork: keep the upstream file",
    );
    let out = stdout(&f.tool(&["verify"]).code(1));
    assert!(out.contains("contains is 0.12.0 (v0.12.0)"), "{out}");
    f.tool(&["finish"]).code(2);
    f.env.tool(&wt, &["record"]).success();
    f.env.commit(&wt, &[], "fork: the file");
    f.tool(&["verify"]).success();
    f.tool(&["finish"]).success();
    assert_eq!(said(&f, &f.publish, "main"), at_release("0.12.0", &one));
}

/// A branch that changes `releases` has the file right by its own setting,
/// not by that of `main`.
#[test]
fn a_file_right_by_the_setting_of_the_branch_stays() {
    let f = keeping(Fork::merge_request());
    let one = upstream(&f, "one.txt");
    tag(&f, "v0.12.0", &one);
    tag(&f, "stable-0.12.5", &one);
    f.tool(&["sync"]).success();
    let config = config_with(&f, "main", "releases = \"v*\"", "releases = \"stable-*\"");
    on_branch(&f, &[(".git-intake.toml", &config)], "fork: other tags");
    on_head(&f, &["record", "--check"]).code(1);
    f.tool(&["sync"]).success();
    let right = ("0.12.5".to_string(), "stable-0.12.5".to_string(), one, None);
    let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
    assert_eq!(said(&f, &f.publish, &head), right);
    on_head(&f, &["record", "--check"]).success();
    f.tool(&["sync"])
        .success()
        .stdout(contains("the update waits for"));
    land(&f);
    assert_eq!(said(&f, &f.publish, "main"), right);
}

/// A configuration on the branch that cannot be read, and may name a file,
/// lands nothing.
#[test]
fn nothing_lands_while_the_setting_of_the_branch_cannot_be_read() {
    let f = keeping(Fork::merge_request());
    upstream(&f, "one.txt");
    f.tool(&["sync"]).success();
    let config = config_with(&f, "main", "releases = \"v*\"", "releases = \"\"");
    on_branch(&f, &[(".git-intake.toml", &config)], "fork: broken");
    let main = f.tip();
    for args in [&["sync"][..], &["land", "--poll", "0", "--timeout", "120"]] {
        let err = stderr(&f.tool(args).code(2));
        assert!(err.contains("upstream files cannot be told"), "{err}");
    }
    assert_eq!(f.tip(), main);
}

/// The upstream follows one of its own, of the same name, and keeps such a
/// file for it: its history says nothing about this repository.
#[test]
fn a_file_in_the_history_of_the_upstream_is_not_ours() {
    let f = keeping(Fork::merge_request());
    let initial = said(&f, &f.publish, "main").2;
    let config = "integration = \"main\"\npublish = { remote = \"origin\" }\n[[upstream]]\nname = \"upstream\"\n\
                  url = \"https://example.com/theirs.git\"\nbranch = \"main\"\n"
        .to_string()
        + RECORD;
    f.env.push_upstream(
        &f.up,
        &[(".git-intake.toml", &config)],
        "chore: follow an upstream",
    );
    let theirs = invented(&initial).replace("0.99.0", "7.0.0");
    f.env.push_upstream(
        &f.up,
        &[(FILE, &theirs)],
        "sync(upstream): record upstream 7.0.0 (v7.0.0)\n\nIntake-Upstream-File: upstream",
    );
    f.env
        .git(&f.up.work, &["rm", "-q", FILE, ".git-intake.toml"]);
    let one = upstream(&f, "one.txt");
    tag(&f, "v0.12.0", &one);
    f.tool(&["sync"]).success();
    land(&f);
    assert_eq!(said(&f, &f.publish, "main"), at_release("0.12.0", &one));
}

/// Makes the next listings of an upstream's tags fail, as a network does, or
/// answer: one for each `x` or `.` of `plan`.
fn break_listings(f: &Fork, plan: &str) {
    let git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("git"))
        .find(|git| git.is_file())
        .unwrap();
    let left = f.env.path("broken-listings");
    let lines: String = plan.chars().map(|c| format!("{c}\n")).collect();
    fs::write(&left, lines).unwrap();
    let shim = f.env.path("bin/git");
    fs::write(
        &shim,
        format!(
            "#!/bin/sh\ncase \" $* \" in *' ls-remote --tags '*)\n  if [ -s '{left}' ]; then\n    \
             now=$(head -n 1 '{left}')\n    sed 1d '{left}' > '{left}.new' && mv '{left}.new' '{left}'\n    \
             [ \"$now\" = x ] && echo 'fatal: the remote end hung up' >&2 && exit 128\n  fi ;;\nesac\n\
             exec '{git}' \"$@\"\n",
            left = left.display(),
            git = git.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
}

fn assert_listings_failed(f: &Fork) {
    let left = fs::read_to_string(f.env.path("broken-listings")).unwrap();
    assert_eq!(left, "");
}

#[test]
fn one_failed_listing_of_the_tags_stops_nothing() {
    let f = keeping(Fork::merge_request());
    let one = upstream(&f, "one.txt");
    tag(&f, "v0.12.0", &one);
    // The first listing of a new update names the targets.
    for (plan, args) in [
        (".x", &["sync"][..]),
        ("x", &["sync"]),
        ("x", &["land", "--poll", "0", "--timeout", "120"]),
    ] {
        break_listings(&f, plan);
        f.tool(args).success();
        assert_listings_failed(&f);
    }
    assert_eq!(said(&f, &f.publish, "main"), at_release("0.12.0", &one));
}

#[test]
fn one_failed_listing_of_the_tags_stops_no_update_by_push() {
    let f = keeping(Fork::new());
    let one = upstream(&f, "one.txt");
    for (plan, command) in [(".x", "start"), ("x", "verify"), ("x", "finish")] {
        break_listings(&f, plan);
        f.tool(&[command]).success();
        assert_listings_failed(&f);
    }
    f.pull();
    let two = upstream(&f, "two.txt");
    tag(&f, "v0.12.0", &two);
    break_listings(&f, ".x.x.x");
    f.tool(&["sync"]).success();
    assert_listings_failed(&f);
    assert_ne!(one, two);
    assert_eq!(said(&f, &f.publish, "main"), at_release("0.12.0", &two));
}

/// A person's amend of the tool's commit keeps its message, and is no proof of
/// a release, nor of the commit of one.
#[test]
fn an_amended_file_never_lands() {
    for version in ["0.99.0", "0.12.0"] {
        let f = keeping(Fork::merge_request());
        let initial = said(&f, &f.publish, "main").2;
        let one = upstream(&f, "one.txt");
        tag(&f, "v0.12.0", &one);
        f.tool(&["sync"]).success();
        let dir = common::forge(&f.env, &f.publish);
        f.env.git(&dir, &["fetch", "-q", "origin"]);
        let branch = format!("origin/{MERGE_REQUEST_BRANCH}");
        f.env.git(&dir, &["checkout", "-q", "--detach", &branch]);
        let text = fs::read_to_string(dir.join(FILE)).unwrap();
        fs::write(dir.join(FILE), with_release(&text, version, Some(&initial))).unwrap();
        f.env
            .git(&dir, &["commit", "-q", "-a", "--amend", "--no-edit"]);
        let to = format!("+HEAD:{MERGE_REQUEST_BRANCH}");
        f.env.git(&dir, &["push", "-q", "origin", &to]);
        land(&f);
        assert_eq!(said(&f, &f.publish, "main"), at_release("0.12.0", &one));
    }
}

/// A tag on the commit the code was taken up to, placed after the update,
/// changes nothing in the file.
#[test]
fn a_tag_placed_later_on_the_taken_commit_fails_no_check() {
    let f = keeping(Fork::new());
    let one = upstream(&f, "one.txt");
    cycle(&f);
    tag(&f, "v0.12.0-rc.1", &one);
    let out = stdout(&f.tool(&["record", "--check"]).success());
    assert!(out.contains("matches the code"), "{out}");
    f.tool(&["record"]).success().stdout(contains("up to date"));
}

/// The first release is tagged on a commit the code already contains, after
/// the setting landed with nothing to name.
#[test]
fn the_first_release_tagged_later_fails_no_check() {
    let f = Fork::new();
    append_config(&f, RECORD);
    let out = stdout(&f.tool(&["record", "--check"]).success());
    assert!(out.contains("contains no release"), "{out}");
    let initial = f.env.rev(&f.up.work, "HEAD");
    tag(&f, "v0.11.0", &initial);
    let out = stdout(&f.tool(&["record", "--check"]).success());
    assert!(out.contains("tagged its release 0.11.0"), "{out}");
    let one = upstream(&f, "one.txt");
    cycle(&f);
    assert_eq!(
        said(&f, &f.publish, "main"),
        beyond("0.11.0", &initial, &one, None)
    );
    // Without the one `main` has, it is missing.
    f.env.git(&f.down, &["rm", "-q", FILE]);
    f.env.git(&f.down, &["commit", "-q", "-m", "fork: gone"]);
    f.tool(&["record", "--check"]).code(1);
}

/// `main` drops the setting and the file while an update is open: the update
/// follows, though its own commits changed the file.
#[test]
fn an_update_follows_main_that_dropped_the_file() {
    for scheduled in [false, true] {
        let f = keeping(match scheduled {
            true => Fork::merge_request(),
            false => Fork::new(),
        });
        upstream(&f, "one.txt");
        if scheduled {
            f.tool(&["sync"]).success();
        } else {
            f.tool(&["start"]).success();
            f.tool(&["verify"]).success();
        }
        let path = f.down.join(".git-intake.toml");
        let cfg = fs::read_to_string(&path).unwrap().replace(RECORD, "");
        f.env.git(&f.down, &["rm", "-q", FILE]);
        f.land(&[(".git-intake.toml", &cfg)], "fork: keep no file");
        let rev = if scheduled {
            f.tool(&["sync"]).success();
            branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap()
        } else {
            f.tool(&["finish"]).success();
            "main".to_string()
        };
        assert!(f.env.has_rev(&f.publish, &format!("{rev}:one.txt")));
        assert!(!f.env.has_rev(&f.publish, &format!("{rev}:{FILE}")));
        if scheduled {
            f.tool(&["land", "--poll", "0", "--timeout", "120"])
                .success();
            assert!(!f.env.has_rev(&f.publish, &format!("main:{FILE}")));
        }
    }
}

/// `main` names another file and moves it while an update is open.
#[test]
fn an_update_follows_main_that_moved_the_file() {
    let f = keeping(Fork::merge_request());
    let initial = said(&f, &f.publish, "main").2;
    let one = upstream(&f, "one.txt");
    f.tool(&["sync"]).success();
    let path = f.down.join(".git-intake.toml");
    let cfg = fs::read_to_string(&path).unwrap().replace(FILE, "up.toml");
    f.env.git(&f.down, &["mv", FILE, "up.toml"]);
    f.land(&[(".git-intake.toml", &cfg)], "fork: move the file");
    f.tool(&["sync"]).success();
    let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
    assert!(!f.env.has_rev(&f.publish, &format!("{head}:{FILE}")));
    let text = show(&f, &f.publish, &head, "up.toml");
    assert!(text.contains(&initial) && text.contains(&one), "{text}");
    f.tool(&["sync"])
        .success()
        .stdout(contains("the update waits for"));
}

#[test]
fn an_ignore_rule_does_not_keep_the_file_out() {
    let f = Fork::new();
    f.land(&[(".gitignore", ".cutwater/\n")], "fork: ignore it");
    append_config(&f, RECORD);
    let one = upstream(&f, "one.txt");
    tag(&f, "v0.12.0", &one);
    // By hand, `git add` would pass over it.
    let initial = f.env.rev(&f.up.work, "HEAD~1");
    tag(&f, "v0.11.0", &initial);
    let out = stdout(&f.tool(&["record"]).success());
    assert!(
        out.contains("`git add --force .cutwater/upstream.toml`"),
        "{out}"
    );
    fs::remove_file(f.down.join(FILE)).unwrap();
    f.tool(&["start"]).success();
    f.tool(&["verify"]).success();
    f.tool(&["finish"]).success();
    assert_eq!(said(&f, &f.publish, "main"), at_release("0.12.0", &one));
}

/// The history still contains what a reverted update brought, and builds
/// with its base are out: the file goes on naming the release.
#[test]
fn a_reverted_update_leaves_the_file_as_it_was() {
    let f = keeping(Fork::new());
    let one = upstream(&f, "one.txt");
    tag(&f, "v0.12.0", &one);
    let before = f.tip();
    cycle(&f);
    let right = fs::read_to_string(f.down.join(FILE)).unwrap();
    let mut range = f
        .env
        .git(
            &f.down,
            &["rev-list", "--first-parent", &format!("{before}..HEAD")],
        )
        .lines()
        .map(String::from)
        .collect::<Vec<_>>();
    // The file's commit, and the sync merge below it.
    assert_eq!(range.len(), 2);
    let merge = range.pop().unwrap();
    f.env
        .git(&f.down, &["revert", "--no-edit", &range.pop().unwrap()]);
    f.env
        .git(&f.down, &["revert", "--no-edit", "-m", "1", &merge]);
    let out = stdout(&f.tool(&["record", "--check"]).code(1));
    assert!(out.contains("contains is 0.12.0 (v0.12.0)"), "{out}");
    f.tool(&["record"]).success();
    assert_eq!(fs::read_to_string(f.down.join(FILE)).unwrap(), right);
    f.env.commit(&f.down, &[], "fork: the file");
    f.tool(&["record", "--check"]).success();
}

/// A fork in merge-request mode that replaces untouched merge requests, with
/// one open at the release 0.12.0.
fn replaceable() -> Fork {
    let f = keeping(Fork::merge_request());
    f.reconfigure(
        "via = \"merge-request\"\n",
        "via = \"merge-request\"\nreplace_after = \"7d\"\n",
    );
    f.reconfigure("mode = \"follow\"\n", "mode = \"follow\"\ntags = \"v*\"\n");
    let one = upstream(&f, "one.txt");
    tag(&f, "v0.12.0", &one);
    f.tool(&["sync"]).success();
    f
}

#[test]
fn the_file_leaves_a_merge_request_untouched() {
    let f = replaceable();
    // A late release recorded on `main` conflicts in the file alone,
    // which the tool resolves itself.
    let initial = said(&f, &f.publish, "main").2;
    tag(&f, "v0.11.1", &initial);
    f.pull();
    f.tool(&["record"]).success();
    f.land(&[], "chore: record upstream 0.11.1");
    f.tool(&["sync"]).success();
    // An edit of the file alone is nothing to keep: an update writes it anew.
    on_branch(&f, &[(FILE, &invented(&initial))], "fork: by hand");
    let two = upstream(&f, "two.txt");
    tag(&f, "v0.13.0", &two);
    f.forge().age(1, 8);
    let out = stdout(&f.tool(&["sync"]).success());
    assert!(out.contains("closed the merge request !1"), "{out}");
    let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
    assert_eq!(said(&f, &f.publish, &head), at_release("0.13.0", &two));
}

#[test]
fn an_upstream_file_commit_with_other_files_keeps_the_merge_request() {
    let f = replaceable();
    let dir = common::forge(&f.env, &f.publish);
    f.env.git(&dir, &["fetch", "-q", "origin"]);
    let branch = format!("origin/{MERGE_REQUEST_BRANCH}");
    f.env.git(&dir, &["checkout", "-q", "--detach", &branch]);
    fs::write(dir.join("notes.txt"), "n\n").unwrap();
    f.env.git(&dir, &["add", "-A"]);
    f.env.git(&dir, &["commit", "-q", "--amend", "--no-edit"]);
    let to = format!("+HEAD:{MERGE_REQUEST_BRANCH}");
    f.env.git(&dir, &["push", "-q", "origin", &to]);
    let two = upstream(&f, "two.txt");
    tag(&f, "v0.13.0", &two);
    f.forge().age(1, 8);
    let out = stdout(&f.tool(&["sync"]).success());
    assert!(
        out.contains("which is neither a sync merge nor a catch-up merge"),
        "{out}"
    );
    assert_eq!(common::open_number(f.forge()), 1);
}

/// The branch a closed merge request leaves holds what was declined, the
/// file and a catch-up merge included, and is removed.
#[test]
fn the_branch_of_a_declined_update_is_removed() {
    for caught_up in [false, true] {
        let f = keeping(Fork::merge_request());
        upstream(&f, "one.txt");
        f.tool(&["sync"]).success();
        if caught_up {
            other_lands(&f, &[("other.txt", "o\n")], "fork: other work");
            f.tool(&["sync"]).success();
        }
        let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
        f.forge().end(1, "closed");
        let full = format!("refs/heads/{MERGE_REQUEST_BRANCH}");
        f.env.git(&f.publish, &["update-ref", &full, &head]);
        let out = stdout(&f.tool(&["sync"]).success());
        assert!(out.contains("declined these targets"), "{out}");
        assert_eq!(branch_tip(&f.publish, MERGE_REQUEST_BRANCH), None);
    }
}

#[test]
fn of_several_upstreams_each_with_the_setting_gets_its_file() {
    let m = Mono::new();
    let env = &m.env;
    let mut config = mono_config(&m.a, &m.b, PUBLISH_BY_PUSH);
    for app in ["a", "b"] {
        config = config.replace(
            &format!("path = \"apps/{app}\"\n"),
            &format!(
                "path = \"apps/{app}\"\nrecord = {{ file = \"{app}.toml\", releases = \"v*\" }}\n"
            ),
        );
    }
    for (up, name) in [(&m.a, "v1.0.0"), (&m.b, "v5.0.0")] {
        env.git(&up.work, &["tag", name]);
        env.git(&up.work, &["push", "-q", "origin", name]);
    }
    m.land(&[(".git-intake.toml", &config)], "mono: the files");
    // The import brings the first releases.
    m.import_all();
    let read = |file: &str| env.git(&m.publish, &["show", &format!("main:{file}")]);
    for (file, name, up) in [("a.toml", "app-a", &m.a), ("b.toml", "app-b", &m.b)] {
        let text = read(file);
        assert!(text.contains(&format!("name = \"{name}\"")), "{text}");
        assert!(text.contains(&env.rev(&up.work, "HEAD")), "{text}");
        assert!(!text.contains("[taken]"), "{text}");
    }
    let first = read("a.toml");
    // An update of one leaves the file of the other.
    let b2 = env.push_upstream(&m.b, &[("b2.txt", "x\n")], "fix: b");
    for step in ["start", "verify", "finish"] {
        m.tool(&[step]).success();
    }
    assert_eq!(read("a.toml"), first);
    assert!(read("b.toml").contains(&b2));
    env.git(&m.down, &["pull", "-q", "--ff-only", "origin", "main"]);
    let out = stdout(&m.tool(&["record", "--check"]).success());
    for file in ["a.toml", "b.toml"] {
        assert!(out.contains(&format!("{file} matches the code")), "{out}");
    }
}

/// Checks `value` against `schema`, a part of `root`, by the keywords
/// cutwater's schema uses; any other keyword fails, so that a new one is not
/// passed over.
fn conforms(root: &serde_json::Value, schema: &serde_json::Value, value: &serde_json::Value) {
    for (key, rule) in schema.as_object().unwrap() {
        match key.as_str() {
            "$schema" | "$defs" | "title" | "description" => {}
            "$ref" => {
                let at = rule.as_str().unwrap().strip_prefix('#').unwrap();
                conforms(root, root.pointer(at).unwrap(), value);
            }
            // What is optional here is another schema or null, and TOML has
            // no null.
            "anyOf" => {
                let one = rule.as_array().unwrap();
                assert_eq!(one[1], serde_json::json!({ "type": "null" }));
                conforms(root, &one[0], value);
            }
            "type" => {
                let is = match value {
                    serde_json::Value::Object(_) => "object",
                    serde_json::Value::String(_) => "string",
                    other => panic!("{other}"),
                };
                let allowed = rule.as_array().map_or(vec![rule], |r| r.iter().collect());
                assert!(allowed.iter().any(|t| *t == is), "{value}: {rule}");
            }
            "required" => {
                for name in rule.as_array().unwrap() {
                    assert!(value.get(name.as_str().unwrap()).is_some(), "{name}");
                }
            }
            "properties" => {
                for (name, member) in value.as_object().unwrap() {
                    conforms(root, &rule[name], member);
                }
            }
            "additionalProperties" => assert_eq!(rule, false),
            other => panic!("the schema has the keyword {other}"),
        }
    }
}

/// The file is what cutwater reads. The schema is a copy of
/// `schema/upstream.schema.json` in cutwater's repository.
#[test]
fn the_file_is_in_the_form_cutwater_reads() {
    let schema: serde_json::Value =
        serde_json::from_str(include_str!("cutwater/upstream.schema.json")).unwrap();
    let f = keeping(Fork::new());
    let check = |taken: bool, tag: bool| {
        let text = show(&f, &f.publish, "main", FILE);
        let value: serde_json::Value = toml::from_str(&text).unwrap();
        assert_eq!(value.get("taken").is_some(), taken, "{text}");
        assert_eq!(value.pointer("/taken/tag").is_some(), tag, "{text}");
        conforms(&schema, &schema, &value);
    };
    check(false, false);
    upstream(&f, "one.txt");
    cycle(&f);
    check(true, false);
    let two = upstream(&f, "two.txt");
    tag(&f, "v0.12.0-rc.1", &two);
    cycle(&f);
    check(true, true);
}

/// The forge closed the merge request before it saw the last push, a
/// catch-up with the file on top: the branch still holds what was declined.
#[test]
fn a_branch_beyond_the_declined_head_is_removed() {
    let f = keeping(Fork::merge_request());
    let one = upstream(&f, "one.txt");
    f.tool(&["sync"]).success();
    f.tool(&["land", "--poll", "0", "--timeout", "120"])
        .success();
    upstream(&f, "two.txt");
    f.tool(&["sync"]).success();
    let declined = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
    // The late release recorded on `main` makes the catch-up conflict in the
    // file, which the tool then writes in a commit on top.
    tag(&f, "v0.12.0", &one);
    f.pull();
    f.tool(&["record"]).success();
    f.land(&[], "chore: record upstream 0.12.0");
    f.tool(&["sync"]).success();
    let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
    assert_eq!(
        file_commits(&f, &f.publish, &format!("{head}~1..{head}")),
        1
    );
    let number = common::open_number(f.forge());
    f.forge().edit(number, |m| m.head = Some(declined.clone()));
    f.forge().end(number, "closed");
    let full = format!("refs/heads/{MERGE_REQUEST_BRANCH}");
    f.env.git(&f.publish, &["update-ref", &full, &head]);
    let out = stdout(&f.tool(&["sync"]).success());
    assert!(out.contains("declined these targets"), "{out}");
    assert_eq!(branch_tip(&f.publish, MERGE_REQUEST_BRANCH), None);
}

/// A catch-up merge that conflicts in the file alone is the tool's; one that
/// holds another change as well is a person's.
#[test]
fn a_change_beside_the_file_in_a_catch_up_keeps_the_merge_request() {
    let f = replaceable();
    let initial = said(&f, &f.publish, "main").2;
    tag(&f, "v0.11.1", &initial);
    f.pull();
    f.tool(&["record"]).success();
    f.land(&[], "chore: record upstream 0.11.1");
    f.tool(&["sync"]).success();
    let dir = common::forge(&f.env, &f.publish);
    f.env.git(&dir, &["fetch", "-q", "origin"]);
    // The catch-up merge again, with a file more, and the tool's commit on
    // top of it as it was.
    let branch = format!("origin/{MERGE_REQUEST_BRANCH}");
    f.env.git(
        &dir,
        &["checkout", "-q", "--detach", &format!("{branch}~1")],
    );
    fs::write(dir.join("notes.txt"), "n\n").unwrap();
    f.env.git(&dir, &["add", "-A"]);
    f.env.git(&dir, &["commit", "-q", "--amend", "--no-edit"]);
    f.env.git(&dir, &["cherry-pick", &branch]);
    let to = format!("+HEAD:{MERGE_REQUEST_BRANCH}");
    f.env.git(&dir, &["push", "-q", "origin", &to]);
    let two = upstream(&f, "two.txt");
    tag(&f, "v0.13.0", &two);
    f.forge().age(1, 8);
    let out = stdout(&f.tool(&["sync"]).success());
    assert!(
        out.contains("holds changes beyond the clean merge of its parents"),
        "{out}"
    );
    assert_eq!(common::open_number(f.forge()), 1);
}

/// A file on `main` that names a release `main` does not contain, whose commit
/// the next update brings, is no release that has landed: the update records
/// what the upstream's tags show.
#[test]
fn a_release_main_does_not_contain_is_not_trusted_once_an_update_brings_it() {
    let f = keeping(Fork::new());
    let one = upstream(&f, "one.txt");
    tag(&f, "v0.12.0", &one);
    let two = upstream(&f, "two.txt");
    f.land(&[(FILE, &invented(&two))], "fork: by hand");
    f.tool(&["record", "--check"]).code(1);
    f.tool(&["start"]).success();
    let right = beyond("0.12.0", &one, &two, None);
    let wt = f.env.update_worktree(&f.down);
    assert_eq!(said(&f, &wt, "HEAD"), right);
    // Kept on the branch, it fails the checks.
    f.env
        .commit(&wt, &[(FILE, &invented(&two))], "fork: as on main");
    let out = stdout(&f.tool(&["verify"]).code(1));
    assert!(out.contains("contains is 0.12.0 (v0.12.0)"), "{out}");
    f.env.tool(&wt, &["record"]).success();
    f.env.commit(&wt, &[], "fork: the file");
    f.tool(&["verify"]).success();
    f.tool(&["finish"]).success();
    assert_eq!(said(&f, &f.publish, "main"), right);
}

/// The same with an update that is open already and catches up with `main`.
#[test]
fn a_catch_up_does_not_trust_a_release_main_does_not_contain() {
    for by_land in [false, true] {
        let f = keeping(Fork::merge_request());
        let one = upstream(&f, "one.txt");
        tag(&f, "v0.12.0", &one);
        let two = upstream(&f, "two.txt");
        f.tool(&["sync"]).success();
        f.land(&[(FILE, &invented(&two))], "fork: by hand");
        let rev = if by_land {
            land(&f);
            "main".to_string()
        } else {
            f.tool(&["sync"]).success();
            on_head(&f, &["record", "--check"]).success();
            branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap()
        };
        assert_eq!(
            said(&f, &f.publish, &rev),
            beyond("0.12.0", &one, &two, None)
        );
    }
}

/// A squash lands the file without the commits it names, and the upstream then
/// withdraws the release: the next update, which brings them, goes by the tags.
#[test]
fn a_squashed_update_does_not_make_a_withdrawn_release_trusted() {
    let f = keeping(Fork::merge_request());
    let initial = said(&f, &f.publish, "main").2;
    let one = upstream(&f, "one.txt");
    tag(&f, "v12.0.0", &one);
    f.tool(&["sync"]).success();
    let fake = f.forge();
    merge_on_fake(&f.env, fake, common::open_number(fake), How::Squash);
    assert_eq!(said(&f, &f.publish, "main"), at_release("12.0.0", &one));
    retag(&f, "v12.0.0", None);
    let two = upstream(&f, "two.txt");
    f.tool(&["sync"]).success();
    let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap();
    assert_eq!(
        said(&f, &f.publish, &head),
        beyond("0.11.0", &initial, &two, None)
    );
    on_head(&f, &["record", "--check"]).success();
}

/// A branch that drops `record` and leaves the file, which nothing would
/// compare any more, does not land; without the file it does.
#[test]
fn a_file_left_without_its_setting_never_lands() {
    let f = keeping(Fork::merge_request());
    let one = upstream(&f, "one.txt");
    tag(&f, "v0.12.0", &one);
    f.tool(&["sync"]).success();
    let config = config_with(&f, "main", RECORD, "");
    on_branch(
        &f,
        &[(".git-intake.toml", &config), (FILE, &invented(&one))],
        "fork: keep no file",
    );
    let main = f.tip();
    for args in [&["sync"][..], &["land", "--poll", "0", "--timeout", "120"]] {
        let err = stderr(&f.tool(args).code(2));
        assert!(err.contains("remove the file too"), "{args:?}: {err}");
    }
    assert_eq!(f.tip(), main);
    let dir = common::forge(&f.env, &f.publish);
    f.env.git(&dir, &["fetch", "-q", "origin"]);
    let branch = format!("origin/{MERGE_REQUEST_BRANCH}");
    f.env.git(&dir, &["checkout", "-q", "--detach", &branch]);
    f.env.git(&dir, &["rm", "-q", FILE]);
    f.env
        .git(&dir, &["commit", "-q", "-m", "fork: nor the file"]);
    let to = format!("HEAD:{MERGE_REQUEST_BRANCH}");
    f.env.git(&dir, &["push", "-q", "origin", &to]);
    land(&f);
    assert!(f.env.has_rev(&f.publish, "main:one.txt"));
    assert!(!f.env.has_rev(&f.publish, &format!("main:{FILE}")));
}

#[test]
fn finish_refuses_a_file_left_without_its_setting() {
    let f = keeping(Fork::new());
    let one = upstream(&f, "one.txt");
    f.tool(&["start"]).success();
    let wt = f.env.update_worktree(&f.down);
    let config = config_with(&f, "main", RECORD, "");
    f.env.commit(
        &wt,
        &[(".git-intake.toml", &config), (FILE, &invented(&one))],
        "fork: keep no file",
    );
    let main = f.tip();
    let out = stdout(&f.tool(&["verify"]).code(1));
    assert!(out.contains("remove the file too"), "{out}");
    f.tool(&["finish"]).code(2);
    assert_eq!(f.tip(), main);
    f.env.git(&wt, &["rm", "-q", FILE]);
    f.env
        .git(&wt, &["commit", "-q", "-m", "fork: nor the file"]);
    f.tool(&["verify"]).success();
    f.tool(&["finish"]).success();
    assert!(!f.env.has_rev(&f.publish, &format!("main:{FILE}")));
}

/// Without knowing what `main` names, an update could lower it: every command
/// stops before it changes anything and names the file, until `main` has one
/// that can be read.
fn assert_unreadable_stops(scheduled: bool, open: bool, why: &str) {
    let f = keeping(match scheduled {
        true => Fork::merge_request(),
        false => Fork::new(),
    });
    let one = upstream(&f, "one.txt");
    tag(&f, "v0.12.0", &one);
    f.tool(&["sync"]).success();
    if scheduled {
        land(&f);
    }
    f.pull();
    let right = show(&f, &f.publish, "main", FILE);
    let two = upstream(&f, "two.txt");
    if open {
        f.tool(&["sync"]).success();
    }
    let text = match why {
        "unknown field" => format!("extra = 1\n{right}"),
        "it is about 'other'" => right.replace("name = \"upstream\"", "name = \"other\""),
        _ => right.replace("version = \"0.12.0\"", "version = \"0.12.O\""),
    };
    assert_ne!(text, right);
    f.land(&[(FILE, &text)], "fork: by hand");
    retag(&f, "v0.12.0", None);
    let main = f.tip();
    let head = branch_tip(&f.publish, MERGE_REQUEST_BRANCH);
    let update: &[&str] = match open {
        true => &["land", "--poll", "0", "--timeout", "120"],
        false => &["start"],
    };
    for args in [&["sync"][..], update, &["record"], &["record", "--check"]] {
        let err = stderr(&f.tool(args).code(2));
        assert!(
            err.contains(".cutwater/upstream.toml at") && err.contains(why),
            "{args:?}: {err}"
        );
        f.env.assert_no_update(&f.down);
    }
    assert_eq!(f.tip(), main);
    assert_eq!(branch_tip(&f.publish, MERGE_REQUEST_BRANCH), head);
    f.land(&[(FILE, &right)], "fork: the file as it was");
    f.tool(&["sync"]).success();
    let rev = match scheduled {
        true => branch_tip(&f.publish, MERGE_REQUEST_BRANCH).unwrap(),
        false => "main".to_string(),
    };
    assert_eq!(
        said(&f, &f.publish, &rev),
        beyond("0.12.0", &one, &two, None)
    );
}

#[test]
fn no_update_starts_while_the_file_on_main_cannot_be_read() {
    assert_unreadable_stops(false, false, "unknown field");
}

#[test]
fn no_scheduled_update_starts_while_the_file_on_main_cannot_be_read() {
    assert_unreadable_stops(true, false, "unknown field");
}

#[test]
fn no_open_update_lands_while_the_file_on_main_cannot_be_read() {
    assert_unreadable_stops(true, true, "unknown field");
}

#[test]
fn no_update_starts_while_the_file_on_main_is_about_another_upstream() {
    assert_unreadable_stops(false, false, "it is about 'other'");
}

#[test]
fn no_update_starts_while_the_file_on_main_contradicts_itself() {
    assert_unreadable_stops(false, false, "its tag v0.12.0");
}

/// `main` has a file, and there is no release it could name: the message says
/// where to remove it, in the update that is kept or on `main`.
#[test]
fn a_file_with_no_release_to_name_is_removed_where_the_message_says() {
    for scheduled in [false, true] {
        let f = keeping(match scheduled {
            true => Fork::merge_request(),
            false => Fork::new(),
        });
        let one = upstream(&f, "one.txt");
        f.land(&[(FILE, &invented(&one))], "fork: by hand");
        retag(&f, "v0.11.0", None);
        let command = if scheduled { "sync" } else { "start" };
        let err = stderr(&f.tool(&[command]).code(2));
        assert!(err.contains("contains no release of upstream"), "{err}");
        assert!(err.contains("remove the file on 'main'"), "{err}");
        if scheduled {
            f.env.assert_no_update(&f.down);
            f.env.git(&f.down, &["rm", "-q", FILE]);
            f.land(&[], "fork: no file");
            f.tool(&["sync"]).success();
            land(&f);
        } else {
            let wt = f.env.update_worktree(&f.down);
            assert!(
                err.contains(&format!("{}, commit that", wt.display())),
                "{err}"
            );
            f.env.git(&wt, &["rm", "-q", FILE]);
            f.env.git(&wt, &["commit", "-q", "-m", "fork: no file"]);
            f.tool(&["continue"]).success();
            f.tool(&["verify"]).success();
            f.tool(&["finish"]).success();
        }
        assert!(f.env.has_rev(&f.publish, "main:one.txt"));
        assert!(!f.env.has_rev(&f.publish, &format!("main:{FILE}")));
    }
}

/// `main` gets the unreadable file after a push-mode update started: `finish`
/// does not take it in, and goes on once `main` is right again.
#[test]
fn finish_does_not_catch_up_with_a_file_that_cannot_be_read() {
    let f = keeping(Fork::new());
    let initial = said(&f, &f.publish, "main").2;
    let one = upstream(&f, "one.txt");
    f.tool(&["start"]).success();
    f.tool(&["verify"]).success();
    let right = show(&f, &f.publish, "main", FILE);
    other_lands(
        &f,
        &[(FILE, &format!("extra = 1\n{right}"))],
        "fork: by hand",
    );
    let err = stderr(&f.tool(&["finish"]).code(2));
    assert!(err.contains("unknown field"), "{err}");
    other_lands(&f, &[(FILE, &right)], "fork: the file as it was");
    f.tool(&["finish"]).success();
    assert_eq!(
        said(&f, &f.publish, "main"),
        beyond("0.11.0", &initial, &one, None)
    );
}

/// The two ways the README gives to lower a wrong release that has landed and
/// that no build was made from.
#[test]
fn a_person_lowers_a_wrong_release_on_main() {
    for by_push in [true, false] {
        let f = keeping(Fork::new());
        let initial = said(&f, &f.publish, "main").2;
        let one = upstream(&f, "one.txt");
        tag(&f, "v12.0.0", &one);
        cycle(&f);
        retag(&f, "v12.0.0", None);
        let wrong = fs::read_to_string(f.down.join(FILE)).unwrap();
        let config = fs::read_to_string(f.down.join(".git-intake.toml")).unwrap();
        if by_push {
            let lowered = with_release(&wrong, "0.11.0", Some(&initial));
            f.env.commit(&f.down, &[(FILE, &lowered)], "fork: lower it");
            // Checked as a branch it fails; pushed, it is what `main` names.
            f.tool(&["record", "--check"]).code(1);
            f.land(&[], "fork: land it");
        } else {
            f.env.git(&f.down, &["rm", "-q", FILE]);
            f.land(
                &[(".git-intake.toml", &config.replace(RECORD, ""))],
                "fork: keep no file",
            );
            fs::write(f.down.join(".git-intake.toml"), &config).unwrap();
            f.tool(&["record"]).success();
            f.land(&[], "fork: keep the file again");
        }
        assert_eq!(said(&f, &f.publish, "main").0, "0.11.0");
        // The commit the code was taken up to has to be right as well.
        let check = f.tool(&["record", "--check"]);
        match by_push {
            true => check.code(1).stdout(contains("was taken from")),
            false => check.success(),
        };
        f.tool(&["record"]).success();
        f.land(&[], "fork: the file");
        f.tool(&["record", "--check"]).success();
        let two = upstream(&f, "two.txt");
        cycle(&f);
        assert_eq!(
            said(&f, &f.publish, "main"),
            beyond("0.11.0", &initial, &two, None)
        );
    }
}
