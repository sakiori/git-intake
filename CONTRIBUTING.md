# Contributing

## Building and testing

The workspace builds with Rust 1.88 or later (`rust-version` in `Cargo.toml`); `rust-toolchain.toml` pins the release that the checks and the release builds use, which rustup installs with its components on first use; a release target is added with `rustup target add`. The tests run the installed `git`, which must be 2.43 or later, and a POSIX `sh`.

```sh
cargo build --locked
cargo nextest run --workspace --locked     # the tests; add a name to run the ones that match
cargo run --locked -p xtask -- man <dir>   # writes the manual pages into <dir>
```

Builds and tests carry no debug information; `CARGO_PROFILE_DEV_DEBUG=true` before a command brings it back for that run.

Every change must pass the checks that CI runs. Each is a task of [mise](https://mise.jdx.dev), which installs the tools they use, such as [cargo-nextest](https://nexte.st/), at the versions CI runs; have [rustup](https://rustup.rs) on the machine first:

```sh
mise trust && mise install
mise run rust:clippy   # one check; `mise tasks` lists them all
mise run rust:check    # every Rust check
mise run test-git      # the tests with the oldest supported git, which the first run builds from source
```

`rust:msrv` builds the workspace and its tests with the release `rust-version` names, which rustup downloads. The `rust:*` tasks come from the shared CI flow, [sakiori-oss/ci](https://gitlab.com/sakiori-oss/ci): `.mise/tasks/sakiori-ci-rust.toml` is an exact copy of the flow's file, and the job `rust-standard` fails when it, the nextest settings or the dev profile leave the flow's standard, so do not edit it. A check of this project's own is a task and a job of another name, as `test-git` is.

The lints are set once, in `[workspace.lints]` of `Cargo.toml`, and every crate inherits them: no `unsafe` code, and no `unwrap` or `expect` outside tests (`clippy.toml`). The few calls into the C library that need `unsafe` allow it on the one function, with the reason.

Merge request pipelines run on Linux, on the group's unprotected Linux runner, tagged `linux-check`, and the merge queue's, which `sakiori-merge` starts for a head it rebased, on the unprotected one tagged `linux-queue`, so a merge request from a fork outside the group finds no runner, and a member of this project with at least the Developer role, having read the change, runs its pipeline here. Only the pipeline of the release merge request, whose two branches are protected, runs on the protected runners, `linux` and, for the macOS archives, `sakiori-oss-macos`. Beside the checks above, they check the pipeline's scripts in `.gitlab/scripts/` with shellcheck, ask a change to what a release ships for a changeset (`cutwater-check`), and, when a change can affect the build, build the release archives of both Linux targets (`archives-linux`).

### Building a release archive

The component `rust-archives` of the shared CI flow, [sakiori-oss/ci](https://gitlab.com/sakiori-oss/ci#rust-archives), builds, checks and packs the archives; its README says which tools a machine needs, `rust-archive` among them, and how to install them. From the root of the repository:

```sh
target=aarch64-apple-darwin
rustup target add "$target" && rustup component add rust-src
rust-archive stage "$target" target/rust-archive
cargo run --locked -p xtask -- man target/rust-archive/man/man1
rust-archive pack "$target" target/rust-archive
```

The macOS archive is built only for a release and its merge request, so a change that can affect the macOS build or behave differently on macOS needs a build and a run there by hand.

The archive carries the license and the copyright notices of every crate the binary links. `deny.toml` says which licenses are accepted, and `about.toml` where the texts lie that cargo-about does not find by itself; a dependency with another license, or whose license files changed under a clarification there, fails the build.

## Behaviour changes

A merge request that changes the behaviour of `git intake` describes the change and its reason, and brings the README and the tests along with it. The plan of the work belongs in the merge request.

## Commits

Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `docs:`, `test:`, `ci:`, `chore:` and so on, with `!` for a breaking change). The type of a commit releases nothing: a changeset does ([RELEASING.md](RELEASING.md#asking-for-a-release)). A merge request lands on `main` as one squashed commit: give the merge request a Conventional Commit title, which GitLab takes as the squash commit message by default.

## Merging

A merge request lands through the merge queue: once it is ready, a maintainer assigns it to the `sakiori-merge` service account (`glab mr update <id> --ready --assignee sakiori-merge`). The bot takes the queue one merge request at a time: it rebases each onto `main`, waits for its pipeline and merges it. Apart from the kind below, nobody merges a merge request by hand, sets auto-merge on it or rebases one that is queued: a merge outside the queue sends every queued merge request back to a new pipeline. When the bot cannot merge one, it assigns it back with a comment that says why; after a conflict, the branch is rebased onto `main`, the conflict resolved, and the merge request assigned again.

The release merge request is queued the same way; `cutwater-mr` leaves it as it is while it is assigned to the account.

A merge request from a fork outside the group stays out of the queue, as it gets its pipeline in this project only when a maintainer starts it. A maintainer merges it with the queue held: the queued merge requests are unassigned first, the maintainer runs the pipeline on the merge request rebased onto the current `main` and merges it once it passes, and the others are assigned again.

## Releases

A change that users would notice carries a changeset, and landing the merge request *Release* makes the release; [RELEASING.md](RELEASING.md) is the maintainers' runbook.

## Security

Report vulnerabilities privately, as [SECURITY.md](SECURITY.md) describes, not in a public issue.
