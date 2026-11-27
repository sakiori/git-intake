//! Follow upstreams taken at their release tags, and the `Intake-Tag`
//! trailer that names the upstream tag of a merged target.

mod common;

use std::fs;

use common::{FORK_FILE, Fork, stderr, stdout};
use predicates::str::contains;

/// Tags `commit` in the fork's upstream as `tag` and pushes the tag.
fn tag(f: &Fork, tag: &str, commit: &str) {
    f.env.git(&f.up.work, &["tag", tag, commit]);
    f.env.git(&f.up.work, &["push", "-q", "origin", tag]);
}

/// Tags `commit` with an annotated tag and pushes it.
fn annotated(f: &Fork, tag: &str, commit: &str) {
    f.env.git(
        &f.up.work,
        &["tag", "-a", "-m", &format!("release {tag}"), tag, commit],
    );
    f.env.git(&f.up.work, &["push", "-q", "origin", tag]);
}

/// A fork that takes its upstream at the release tags matching `v*`.
fn release_fork() -> Fork {
    let f = Fork::new();
    f.reconfigure("mode = \"follow\"\n", "mode = \"follow\"\ntags = \"v*\"\n");
    f
}

fn push(f: &Fork, n: &str) -> String {
    f.env.push_upstream(
        &f.up,
        &[(&format!("{n}.txt"), "x\n")],
        &format!("upstream: {n}"),
    )
}

/// The message of the integration tip, ending with a line break.
fn tip_message(f: &Fork) -> String {
    f.env.git(&f.down, &["log", "-1", "--format=%B", "main"]) + "\n"
}

/// An update cycle; the local `main` then follows the publish remote, as
/// a person pulls it to read and change it.
fn cycle(f: &Fork, args: &[&str]) {
    let main = f.env.rev(&f.down, "main");
    f.tool(args).success();
    f.tool(&["verify"]).success();
    f.tool(&["finish"]).success();
    f.env.assert_no_update(&f.down);
    // `finish` published the update and left the local `main` alone.
    assert_eq!(f.env.rev(&f.down, "main"), main);
    f.pull();
}

#[test]
fn start_takes_the_newest_release_tag_on_the_branch() {
    let f = release_fork();
    let env = &f.env;
    let c1 = push(&f, "c1");
    let c2 = push(&f, "c2");
    let c3 = push(&f, "c3");
    let dev = push(&f, "dev");
    // Version order, not commit order: 0.10.0 is newer than 0.9.0.
    annotated(&f, "v0.10.0", &c2);
    tag(&f, "v0.9.0", &c3);
    tag(&f, "v0.2.0", &c1);
    // A prerelease, a name that is not a version and a tag outside the
    // pattern are never release targets, whatever they point at.
    tag(&f, "v0.11.0-rc.1", &dev);
    // Build metadata marks a build, not a release.
    tag(&f, "v0.20.0+build.1", &c3);
    tag(&f, "vnext", &dev);
    tag(&f, "release-9.0.0", &dev);
    // A newer release on a branch the upstream's main branch lacks.
    env.git(&f.up.work, &["switch", "-q", "-c", "maint", &c3]);
    let side = env.commit(&f.up.work, &[("side.txt", "s\n")], "upstream: side");
    env.git(&f.up.work, &["push", "-q", "origin", "maint"]);
    tag(&f, "v0.12.0", &side);
    env.git(&f.up.work, &["switch", "-q", "main"]);
    // The repository's own tags stay as they are.
    env.git(&f.down, &["tag", "own-tag", "main"]);

    let start = f.tool(&["start"]).success();
    let out = stdout(&start);
    assert!(
        out.contains(&format!("upstream: queued at {} (v0.10.0)", &c2[..12])),
        "{out}"
    );
    let status = env.tool_json(&f.down, &["status", "--json"], 0);
    let queued = &status["update"]["upstreams"][0];
    assert_eq!(queued["target"], c2.as_str());
    assert_eq!(queued["tag"], "v0.10.0");
    assert!(queued["rev"].is_null());
    f.tool(&["verify"]).success();
    f.tool(&["finish"]).success();
    env.assert_no_update(&f.down);
    f.pull();

    assert_eq!(env.rev(&f.down, "main^2"), c2);
    let msg = tip_message(&f);
    assert!(
        msg.contains(&format!(
            "Intake-Upstream: upstream\nIntake-Target: {c2}\nIntake-Tag: v0.10.0\n"
        )),
        "{msg}"
    );
    assert!(
        msg.starts_with(&format!(
            "sync(upstream): merge upstream/main at {} (v0.10.0)",
            &c2[..7]
        )),
        "{msg}"
    );
    // Release tooling reads the merged release from the history alone.
    let merged = env.git(
        &f.down,
        &[
            "log",
            "-1",
            "--format=%(trailers:key=Intake-Tag,valueonly)",
            "--grep=^Intake-Upstream: upstream$",
            "main",
        ],
    );
    assert_eq!(merged, "v0.10.0");
    // No upstream tag entered the repository.
    assert_eq!(env.git(&f.down, &["tag", "--list"]), "own-tag");
    let report = env.tool_json(&f.down, &["report", "--json"], 0);
    assert_eq!(report["upstreams"][0]["tag"], "v0.10.0");
    f.tool(&["report"])
        .success()
        .stdout(contains("target tag: v0.10.0"));

    // The release is taken: the commits after it do not count as behind.
    let status = env.tool_json(&f.down, &["status", "--json"], 0);
    let up = &status["upstreams"][0];
    assert_eq!(up["state"], "current");
    assert_eq!(up["tags"], "v*");
    assert_eq!(up["release"], c2.as_str());
    assert_eq!(up["release_tag"], "v0.10.0");
    assert_eq!(up["tip"], dev.as_str());
    assert_eq!(up["commits_behind"], 0);
    assert_eq!(up["last_synced"], c2.as_str());
    assert_eq!(up["last_synced_tag"], "v0.10.0");
    f.tool(&["status", "--check"]).success();
    f.tool(&["start"])
        .success()
        .stdout(contains(format!(
            "upstream: current at {} (v0.10.0)",
            &c2[..12]
        )))
        .stdout(contains("nothing to update"));
    env.assert_no_update(&f.down);
    assert_eq!(env.git(&f.down, &["tag", "--list"]), "own-tag");
}

#[test]
fn status_counts_behind_against_the_newest_release_and_shows_the_branch_tip() {
    let f = release_fork();
    let env = &f.env;
    let c1 = push(&f, "c1");
    tag(&f, "v1.0.0", &c1);
    cycle(&f, &["start"]);
    let c2 = push(&f, "c2");
    let c3 = push(&f, "c3");
    let dev = push(&f, "dev");
    tag(&f, "v1.1.0", &c3);

    let status = env.tool_json(&f.down, &["status", "--json"], 0);
    let up = &status["upstreams"][0];
    assert_eq!(up["state"], "behind");
    assert_eq!(up["commits_behind"], 2);
    assert_eq!(up["release"], c3.as_str());
    assert_eq!(up["release_tag"], "v1.1.0");
    assert_eq!(up["tip"], dev.as_str());
    assert_eq!(up["last_synced_tag"], "v1.0.0");
    let text = stdout(&f.tool(&["status"]).success());
    assert!(text.contains(&format!("{} (v1.0.0)", &c1[..12])), "{text}");
    assert!(text.contains(&format!("{} (v1.1.0)", &c3[..12])), "{text}");
    assert!(
        text.contains(&format!(
            "upstream: takes release tags 'v*'; the branch tip {} is 1 commit past v1.1.0",
            &dev[..12]
        )),
        "{text}"
    );
    f.tool(&["status", "--check"])
        .code(1)
        .stdout(contains("upstream: 2 commits behind"));

    let log = env.tool_json(&f.down, &["log", "--json"], 0);
    let commits: Vec<&str> = log["upstreams"][0]["commits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["commit"].as_str().unwrap())
        .collect();
    assert_eq!(commits, [c3.as_str(), c2.as_str()]);
    assert_eq!(log["upstreams"][0]["release_tag"], "v1.1.0");
    f.tool(&["log"])
        .success()
        .stdout(contains("2 commits not in main up to v1.1.0"));
}

#[test]
fn without_a_release_tag_start_refuses_and_status_says_so() {
    let f = release_fork();
    let env = &f.env;
    let c1 = push(&f, "c1");
    tag(&f, "v1.0.0-rc.1", &c1);
    tag(&f, "other-1.0.0", &c1);
    let main = env.rev(&f.down, "main");

    f.tool(&["start"]).code(2).stderr(contains(format!(
        "upstream 'upstream': no tag of {} matching 'v*' is a release version on upstream/main as fetched; \
         name the target with `git intake start upstream=<rev>`",
        f.up.url()
    )));
    env.assert_no_update(&f.down);
    assert_eq!(env.rev(&f.down, "main"), main);

    let status = env.tool_json(&f.down, &["status", "--json"], 0);
    let up = &status["upstreams"][0];
    assert_eq!(up["state"], "no_release");
    assert!(up["release"].is_null());
    assert_eq!(up["tip"], c1.as_str());
    f.tool(&["status", "--check"])
        .code(1)
        .stdout(contains("no release"));
}

#[test]
fn a_named_revision_overrides_the_release_tags() {
    let f = release_fork();
    let env = &f.env;
    let c1 = push(&f, "c1");
    tag(&f, "v1.0.0", &c1);
    let dev = push(&f, "dev");

    cycle(&f, &["start", &format!("upstream={dev}")]);
    assert_eq!(env.rev(&f.down, "main^2"), dev);
    let msg = tip_message(&f);
    assert!(!msg.contains("Intake-Tag"), "{msg}");

    // The newest release is older than what the branch holds: nothing to take.
    f.tool(&["start"]).success().stdout(contains(format!(
        "upstream: current at {} (v1.0.0)",
        &c1[..12]
    )));
    env.assert_no_update(&f.down);
}

#[test]
fn a_named_tag_is_recorded_without_the_tags_setting() {
    let f = Fork::new();
    let env = &f.env;
    let c1 = push(&f, "c1");
    let c2 = push(&f, "c2");
    let c3 = push(&f, "c3");
    annotated(&f, "v2.0.0", &c1);
    tag(&f, "v2.1.0", &c2);
    tag(&f, "stable", &c2);

    // A tag named on the command line is the one recorded.
    cycle(&f, &["start", "upstream=stable"]);
    let msg = tip_message(&f);
    assert!(msg.contains("Intake-Tag: stable\n"), "{msg}");

    // A commit that only tags without a version name gets no trailer.
    tag(&f, "archive/c3", &c3);
    let c4 = push(&f, "c4");
    cycle(&f, &["start", &format!("upstream={c3}")]);
    let msg = tip_message(&f);
    assert!(!msg.contains("Intake-Tag"), "{msg}");
    let status = env.tool_json(&f.down, &["status", "--json"], 0);
    assert!(status["upstreams"][0]["last_synced_tag"].is_null());
    assert!(status["upstreams"][0]["release"].is_null());

    // A target taken at the fetched tip that an upstream tag names gets it.
    tag(&f, "v3.0.0", &c4);
    cycle(&f, &["start"]);
    let msg = tip_message(&f);
    assert!(msg.contains("Intake-Tag: v3.0.0\n"), "{msg}");
    let status = env.tool_json(&f.down, &["status", "--json"], 0);
    assert_eq!(status["upstreams"][0]["last_synced_tag"], "v3.0.0");
}

#[test]
fn a_commit_with_several_tags_records_the_newest_release() {
    let f = Fork::new();
    let c1 = push(&f, "c1");
    tag(&f, "latest", &c1);
    tag(&f, "v1.9.0", &c1);
    tag(&f, "v1.10.0", &c1);
    cycle(&f, &["start", &format!("upstream={}", &c1[..10])]);
    let msg = tip_message(&f);
    assert!(msg.contains("Intake-Tag: v1.10.0\n"), "{msg}");
    assert_eq!(msg.matches("Intake-Tag").count(), 1, "{msg}");
}

#[test]
fn the_release_tags_of_a_port_upstream_are_refused() {
    let f = Fork::port();
    f.reconfigure("mode = \"port\"\n", "mode = \"port\"\ntags = \"v*\"\n");
    f.tool(&["status"]).code(2).stderr(contains(
        "upstream 'upstream': `tags` selects the target of a follow upstream; an upstream in `port` mode cannot have it",
    ));
}

/// The git commands `status --json` runs, with its document.
fn traced_status(f: &Fork, name: &str) -> (serde_json::Value, String) {
    let trace = f.env.path(name);
    let trace_path = trace.to_string_lossy().into_owned();
    let assert = f
        .env
        .tool_env(
            &f.down,
            &["status", "--json"],
            &[("GIT_TRACE", &trace_path)],
        )
        .success();
    let status = serde_json::from_slice(&assert.get_output().stdout).unwrap();
    (status, std::fs::read_to_string(&trace).unwrap())
}

fn git_commands(log: &str) -> usize {
    log.lines()
        .filter(|l| l.contains("trace: built-in: git "))
        .count()
}

#[test]
fn releases_outside_the_branch_cost_no_git_command_each() {
    let f = release_fork();
    let env = &f.env;
    let c1 = push(&f, "c1");
    tag(&f, "v0.1.0", &c1);
    let (_, before) = traced_status(&f, "git-trace-before");
    // Forty newer releases on a branch the upstream's main branch lacks,
    // so their commits are never fetched.
    env.git(&f.up.work, &["switch", "-q", "-c", "maint", &c1]);
    for n in 1..=40 {
        let c = env.commit(
            &f.up.work,
            &[("m.txt", &format!("{n}\n"))],
            "upstream: maint",
        );
        env.git(&f.up.work, &["tag", &format!("v1.{n}.0"), &c]);
    }
    env.git(&f.up.work, &["push", "-q", "origin", "maint", "--tags"]);
    env.git(&f.up.work, &["switch", "-q", "main"]);

    let (status, log) = traced_status(&f, "git-trace");
    assert_eq!(status["upstreams"][0]["release_tag"], "v0.1.0");
    // The forty releases add next to nothing to what one release costs.
    let (without, with) = (git_commands(&before), git_commands(&log));
    assert!(
        with <= without + 2,
        "{with} git commands with the releases, {without} without:\n{log}"
    );
    let ancestry = log.lines().filter(|l| l.contains("--is-ancestor")).count();
    assert!(ancestry <= 2, "{ancestry} ancestry checks:\n{log}");
}

#[test]
fn prerelease_tags_count_as_targets_when_the_upstream_says_so() {
    let f = Fork::new();
    f.reconfigure(
        "mode = \"follow\"\n",
        "mode = \"follow\"\ntags = \"v*-nightly.*\"\nprereleases = true\n",
    );
    let env = &f.env;
    let c1 = push(&f, "c1");
    let c2 = push(&f, "c2");
    push(&f, "dev");
    tag(&f, "v1.2.3-nightly.20260101.7", &c1);
    tag(&f, "v1.2.3-nightly.20260102.8", &c2);
    tag(&f, "v1.2.3-nightly.20260102.8+build.1", &c2);

    f.tool(&["start"]).success().stdout(contains(format!(
        "upstream: queued at {} (v1.2.3-nightly.20260102.8)",
        &c2[..12]
    )));
    f.tool(&["verify"]).success();
    f.tool(&["finish"]).success();
    f.pull();
    assert_eq!(env.rev(&f.down, "main^2"), c2);
    let msg = tip_message(&f);
    assert!(
        msg.contains("Intake-Tag: v1.2.3-nightly.20260102.8\n"),
        "{msg}"
    );
    let status = env.tool_json(&f.down, &["status", "--json"], 0);
    assert_eq!(status["upstreams"][0]["state"], "current");
    assert_eq!(
        status["upstreams"][0]["release_tag"],
        "v1.2.3-nightly.20260102.8"
    );
}

/// A fork synced at `v1.0.0` whose own changes to `f1` to `f4` conflict
/// with the upstream's: `v1.1.0` changes `f1` and `f2`, `v1.2.0` also `f3`,
/// and `v1.3.0` also `f4`, so their merges conflict in 2, 3 and 4 files.
fn limited_fork(limit: u32) -> (Fork, [String; 3]) {
    let f = Fork::new();
    f.reconfigure(
        "mode = \"follow\"\n",
        &format!("mode = \"follow\"\ntags = \"v*\"\nmax_conflicts = {limit}\n"),
    );
    let env = &f.env;
    let files = ["f1", "f2", "f3", "f4"];
    let base: Vec<(String, &str)> = files
        .iter()
        .map(|n| (format!("{n}.txt"), "base\n"))
        .collect();
    let base: Vec<(&str, &str)> = base.iter().map(|(p, c)| (p.as_str(), *c)).collect();
    let c0 = env.push_upstream(&f.up, &base, "upstream: base");
    tag(&f, "v1.0.0", &c0);
    cycle(&f, &["start"]);
    let ours: Vec<(String, &str)> = files
        .iter()
        .map(|n| (format!("{n}.txt"), "ours\n"))
        .collect();
    let ours: Vec<(&str, &str)> = ours.iter().map(|(p, c)| (p.as_str(), *c)).collect();
    env.commit(&f.down, &ours, "fork: our changes");
    env.git(&f.down, &["push", "-q", "origin", "main"]);
    let mut tagged = Vec::new();
    for (version, changed) in [
        ("v1.1.0", &files[..2]),
        ("v1.2.0", &files[2..3]),
        ("v1.3.0", &files[3..]),
    ] {
        let theirs: Vec<(String, &str)> = changed
            .iter()
            .map(|n| (format!("{n}.txt"), "theirs\n"))
            .collect();
        let theirs: Vec<(&str, &str)> = theirs.iter().map(|(p, c)| (p.as_str(), *c)).collect();
        let c = env.push_upstream(&f.up, &theirs, &format!("upstream: {version}"));
        tag(&f, version, &c);
        tagged.push(c);
    }
    push(&f, "dev");
    (f, tagged.try_into().unwrap())
}

#[test]
fn the_conflict_limit_takes_the_newest_tag_within_it() {
    let (f, [_, v12, _]) = limited_fork(3);
    let env = &f.env;
    let out = stdout(&f.tool(&["status", "--check"]).code(1));
    assert!(
        out.contains(
            "upstream: 3 commits behind; an update would take v1.2.0, within max_conflicts = 3, and would conflict in:\n  f1.txt\n  f2.txt\n  f3.txt\n"
        ),
        "{out}"
    );
    let status = env.tool_json(&f.down, &["status", "--check", "--json"], 1);
    let up = &status["upstreams"][0];
    assert_eq!(up["next_tag"], "v1.2.0");
    assert_eq!(up["next_target"], v12.as_str());
    assert_eq!(up["next_within_limit"], true);
    assert_eq!(up["release_tag"], "v1.3.0");
    assert_eq!(up["conflicts"].as_array().unwrap().len(), 3);

    let out = stdout(&f.tool(&["start"]).code(1));
    assert!(
        out.contains(
            "upstream: takes v1.2.0, predicted to conflict in 3 files, within max_conflicts = 3; \
             passed over v1.3.0 (4 files) for the limit"
        ),
        "{out}"
    );
    let status = env.tool_json(&f.down, &["status", "--json"], 0);
    assert_eq!(status["update"]["upstreams"][0]["target"], v12.as_str());
    assert_eq!(status["update"]["upstreams"][0]["tag"], "v1.2.0");
    f.tool(&["abort"]).success();

    // `sync` takes the same tag, and stops on its conflicts.
    let out = stdout(&f.tool(&["sync"]).code(1));
    assert!(
        out.contains("upstream: takes v1.2.0, predicted to conflict in 3 files"),
        "{out}"
    );
    let status = env.tool_json(&f.down, &["status", "--json"], 0);
    assert_eq!(status["update"]["upstreams"][0]["tag"], "v1.2.0");
}

#[test]
fn without_a_tag_within_the_limit_the_oldest_newer_tag_is_taken() {
    let (f, [v11, _, _]) = limited_fork(1);
    let out = stdout(&f.tool(&["start"]).code(1));
    assert!(
        out.contains(
            "upstream: takes v1.1.0, the oldest newer tag, predicted to conflict in 2 files; no newer tag is \
             within max_conflicts = 1; passed over v1.3.0 (4 files), v1.2.0 (3 files) for the limit"
        ),
        "{out}"
    );
    let status = f.env.tool_json(&f.down, &["status", "--json"], 0);
    assert_eq!(status["update"]["upstreams"][0]["target"], v11.as_str());
    f.tool(&["abort"]).success();
    let status = f
        .env
        .tool_json(&f.down, &["status", "--check", "--json"], 1);
    assert_eq!(status["upstreams"][0]["next_tag"], "v1.1.0");
    assert_eq!(status["upstreams"][0]["next_within_limit"], false);
}

#[test]
fn a_named_revision_overrides_the_conflict_limit() {
    let (f, [_, _, v13]) = limited_fork(1);
    let out = stdout(&f.tool(&["start", "upstream=v1.3.0"]).code(1));
    assert!(!out.contains("max_conflicts"), "{out}");
    let status = f.env.tool_json(&f.down, &["status", "--json"], 0);
    assert_eq!(status["update"]["upstreams"][0]["target"], v13.as_str());
    assert_eq!(status["update"]["upstreams"][0]["tag"], "v1.3.0");
}

#[test]
fn status_check_agrees_with_start_on_a_lower_version_after_the_newest() {
    let f = Fork::new();
    f.reconfigure(
        "mode = \"follow\"\n",
        "mode = \"follow\"\ntags = \"v*\"\nmax_conflicts = 5\n",
    );
    let c0 = push(&f, "c0");
    tag(&f, "v2.0.0", &c0);
    cycle(&f, &["start"]);
    let c1 = push(&f, "c1");
    tag(&f, "v1.9.9", &c1);
    let status = f
        .env
        .tool_json(&f.down, &["status", "--check", "--json"], 1);
    assert_eq!(status["upstreams"][0]["state"], "behind");
    assert_eq!(status["upstreams"][0]["next_tag"], "v1.9.9");
    assert_eq!(status["upstreams"][0]["next_target"], c1.as_str());
    assert_eq!(status["upstreams"][0]["commits_behind"], 1);
    f.tool(&["start"])
        .success()
        .stdout(contains("upstream: takes v1.9.9"));
}

#[test]
fn status_check_forecasts_from_the_tip_start_would_update_from() {
    let f = Fork::new();
    f.reconfigure(
        "mode = \"follow\"\n",
        "mode = \"follow\"\ntags = \"v*\"\nmax_conflicts = 5\n",
    );
    let c0 = push(&f, "c0");
    tag(&f, "v1.0.0", &c0);
    cycle(&f, &["start"]);
    // This clone lags the publish remote, which holds the update already.
    f.env.git(&f.down, &["reset", "-q", "--hard", "main^"]);
    let status = f
        .env
        .tool_json(&f.down, &["status", "--check", "--json"], 0);
    assert_eq!(status["upstreams"][0]["state"], "current");
    assert!(status["upstreams"][0]["next_tag"].is_null());
    f.tool(&["start"])
        .success()
        .stdout(contains("every selected upstream is current"));
}

#[test]
fn sync_with_a_current_merge_request_plans_nothing_within_the_limit() {
    let f = Fork::merge_request();
    f.reconfigure(
        "mode = \"follow\"\n",
        "mode = \"follow\"\ntags = \"v*\"\nmax_conflicts = 5\n",
    );
    let c0 = push(&f, "c0");
    tag(&f, "v1.0.0", &c0);
    f.tool(&["start"]).success();
    f.tool(&["finish"]).success();
    let c1 = push(&f, "c1");
    tag(&f, "v1.1.0", &c1);
    let trace = f.env.path("trace");
    let out = f
        .env
        .tool_env(
            &f.down,
            &["sync"],
            &[("GIT_TRACE", &trace.to_string_lossy())],
        )
        .success();
    let out = stdout(&out);
    assert!(
        out.contains("the update waits for the merge request"),
        "{out}"
    );
    assert!(out.contains("upstream: moved on to"), "{out}");
    assert!(!out.contains("upstream: takes"), "{out}");
    let trace = std::fs::read_to_string(trace).unwrap();
    assert!(!trace.contains("merge-tree"), "{trace}");
}

/// A fork of `v*` releases synced at `v1.0.0`, which changed `u1.txt` to
/// `u3.txt` on the upstream's branch, with a change of its own to the line
/// `two` of the fork's file. The upstream then rebuilt its branch on a newer
/// base and released `v3.0.0`, which lacks `v1.0.0`: it brings the same
/// files in another form and changes the line `two` too. Returns the
/// commits of `v1.0.0` and `v3.0.0`.
fn rebuilt_release(f: &Fork) -> (String, String) {
    let env = &f.env;
    f.reconfigure(
        "mode = \"follow\"\n",
        "mode = \"follow\"\ntags = \"v*\"\nmax_conflicts = 1\n",
    );
    let before = env.rev(&f.up.work, "HEAD");
    let files = |content: &'static str| {
        [
            ("u1.txt", content),
            ("u2.txt", content),
            ("u3.txt", content),
        ]
    };
    let l = env.push_upstream(&f.up, &files("old\n"), "upstream: release 1");
    tag(f, "v1.0.0", &l);
    cycle(f, &["start"]);
    f.land(&[(FORK_FILE, "one\nTWO-fork\nthree\n")], "fork: change two");

    env.git(&f.up.work, &["reset", "-q", "--hard", &before]);
    env.commit(
        &f.up.work,
        &[("base.txt", "newer base\n")],
        "upstream: newer base",
    );
    let mut rebuilt = files("new\n").to_vec();
    rebuilt.push((FORK_FILE, "one\ntwo-upstream\nthree\n"));
    let t = env.commit(&f.up.work, &rebuilt, "upstream: release 3");
    env.git(
        &f.up.work,
        &["push", "-q", "--force", "origin", "HEAD:main"],
    );
    tag(f, "v3.0.0", &t);
    (l, t)
}

#[test]
fn a_rewritten_upstream_is_taken_only_when_its_rewrite_is_accepted() {
    let f = Fork::new();
    let env = &f.env;
    let (l, t) = rebuilt_release(&f);
    let advice = "git intake start --rewritten upstream=<rev>";

    let refused = f.tool(&["start"]).code(2);
    assert!(stderr(&refused).contains("upstream 'upstream' was rewritten"));
    assert!(stderr(&refused).contains(advice), "{}", stderr(&refused));
    f.tool(&["start", "upstream=v3.0.0"]).code(2);
    env.assert_no_update(&f.down);
    f.tool(&["status"]).success().stdout(contains(advice));
    f.tool(&["doctor"]).code(1).stdout(contains(advice));
    f.tool(&["sync"]).code(1).stdout(contains(advice));
    env.assert_no_update(&f.down);
    // git's own merge base is the commit the two lines share, so a plain
    // merge conflicts in every file both forms of the upstream changed.
    let plain = env.git_output(
        &f.down,
        &["merge-tree", "--write-tree", "--name-only", "main", &t],
    );
    assert!(String::from_utf8_lossy(&plain.stdout).contains("u1.txt"));

    // Only the downstream's own change conflicts: the merge base is v1.0.0.
    let base = f.tip();
    let start = f.tool(&["start", "--rewritten", "upstream=v3.0.0"]).code(1);
    let out = stdout(&start);
    assert!(
        out.contains(&format!(
            "with the last synced commit {} as the merge base",
            &l[..12]
        )),
        "{out}"
    );
    assert!(out.contains(&format!("  {FORK_FILE}  (")), "{out}");
    assert!(!out.contains("u1.txt"), "{out}");
    let wt = env.update_worktree(&f.down);
    assert_eq!(fs::read_to_string(wt.join("u1.txt")).unwrap(), "new\n");
    assert_eq!(
        fs::read_to_string(wt.join("base.txt")).unwrap(),
        "newer base\n"
    );

    fs::write(wt.join(FORK_FILE), "one\nTWO-fork\nthree\n").unwrap();
    env.git(&wt, &["add", FORK_FILE]);
    f.tool(&["continue"]).success();
    let msg = env.git(&wt, &["log", "-1", "--format=%B"]);
    assert!(msg.contains("Intake-Upstream: upstream"), "{msg}");
    assert!(msg.contains(&format!("Intake-Target: {t}")), "{msg}");
    assert!(msg.contains("Intake-Tag: v3.0.0"), "{msg}");
    assert!(msg.contains(&format!("Intake-Rewritten: {l}")), "{msg}");
    assert_eq!(env.rev(&wt, "HEAD^1"), base);
    assert_eq!(env.rev(&wt, "HEAD^2"), t);

    let vars = env.tool_json(&wt, &["env", "--json"], 0);
    assert_eq!(vars["GIT_INTAKE_UPSTREAM_UPSTREAM_TARGET"], t.as_str());
    assert_eq!(vars["GIT_INTAKE_UPSTREAM_UPSTREAM_PREVIOUS"], l.as_str());
    f.tool(&["verify"]).success();
    f.tool(&["finish"]).success();
    f.pull();

    let status = env.tool_json(&f.down, &["status", "--json"], 0);
    let up = &status["upstreams"][0];
    assert_eq!(up["state"], "current", "{up}");
    assert_eq!(up["last_synced"], t.as_str());
    assert_eq!(up["last_synced_tag"], "v3.0.0");
    f.tool(&["doctor"]).success();
    f.tool(&["start", "--rewritten", "upstream=v3.0.0"])
        .code(2)
        .stderr(contains("upstream 'upstream' was not rewritten"));

    // The next release is an ordinary update again.
    let next = push(&f, "next");
    tag(&f, "v3.1.0", &next);
    cycle(&f, &["start"]);
    assert_eq!(env.rev(&f.publish, "main^2"), next);
    assert_eq!(
        fs::read_to_string(f.down.join(FORK_FILE)).unwrap(),
        "one\nTWO-fork\nthree\n"
    );
    let status = env.tool_json(&f.down, &["status", "--json"], 0);
    assert_eq!(status["upstreams"][0]["state"], "current");
}

#[test]
fn a_rewritten_upstream_at_a_commit_the_integration_branch_has_is_refused() {
    let f = Fork::new();
    let env = &f.env;
    rebuilt_release(&f);
    // The rebuilt branch's new base reached the integration branch by hand.
    let newer = env.rev(&f.up.work, "HEAD~1");
    env.git(&f.down, &["fetch", "-q", &f.up.url(), "main"]);
    env.git(
        &f.down,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            "fork: take the newer base",
            &newer,
        ],
    );
    env.git(&f.down, &["push", "-q", "origin", "main"]);

    f.tool(&["start", "--rewritten", &format!("upstream={newer}")])
        .code(2)
        .stderr(contains(
            "the integration branch already contains the target",
        ))
        .stderr(contains("the upstream stays rewritten"));
    env.assert_no_update(&f.down);
}
