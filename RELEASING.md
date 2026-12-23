# Releasing

This is the maintainers' runbook for releases on GitLab.com: how a change asks for a release, how a release is made, the settings it relies on, how to finish one that stopped halfway, how to check one, and the later move to crates.io.

[cutwater](https://gitlab.com/sakiori-oss/cutwater) makes the releases, and the component `rust-archives` of the shared CI flow, [sakiori-oss/ci](https://gitlab.com/sakiori-oss/ci#rust-archives), builds their files. Their READMEs describe both in full. `.cutwater/config.toml` says what a release is made of, and `.cutwater/versions.toml`, which only cutwater writes, holds the released version.

## Asking for a release

A merge request that changes what a release ships carries a changeset: a Markdown file in `.changeset/`, under any name, that says how far the version rises and what the changelog tells users.

```markdown
---
"git-intake": patch
---

`git intake land` waits for the pipeline of the head after a push.
```

`cutwater add` asks for these and writes the file; cutwater's README says how to [install it](https://gitlab.com/sakiori-oss/cutwater#install). In `0.x` a breaking change is `minor`, and a feature, a fix or a performance change is `patch`. A change that no user would notice takes a changeset that releases nothing, which `cutwater add --empty` writes.

The job `cutwater-check` fails a merge request that changes one of the files `shipped` in `.cutwater/config.toml` names and carries no changeset. The Rust release and the tools an archive is built with come from the shared CI flow, so a merge request that raises the flow needs none, and its effect on the binaries ships with the next release; add a changeset by hand when it should be released by itself.

## Making a release

1. Once a changeset is on `main`, the job `cutwater-mr` opens the merge request *Release* from the branch `cutwater/release`, and every push to `main` brings it up to date. It raises the version in `Cargo.toml`, `Cargo.lock` and `.cutwater/versions.toml` by the highest bump asked for, writes the entry in `CHANGELOG.md` and deletes the changesets.
2. Its pipeline runs the checks, builds the archives of every target as the release will, and checks the release with `cutwater-goal`.
3. Landing it through the merge queue, like any other merge request, makes the release. Queue it while the Mac that builds the macOS archive is awake and online: its pipeline builds it too, and the queue waits up to two hours for a pipeline. Nobody edits its branch or creates a tag by hand.
4. In the pipeline of the commit that lands, `archives-linux` and `archives-macos` build the archives again from that commit, without a cache. `cutwater-publish` then writes `SHA256SUMS` over them, signs it with cosign, uploads the files to the generic package `git-intake` of the version `X.Y.Z`, tags the commit `vX.Y.Z` and creates the GitLab Release, which links every file and carries the changelog entry.

The macOS archive is built on the runner tagged `sakiori-oss-macos`, in a virtual machine that is deleted after the job; the shared CI flow's [docs/macos-runner.md](https://gitlab.com/sakiori-oss/ci/-/blob/main/docs/macos-runner.md) says how the runner is set up. It takes jobs of protected branches alone, so no other merge request builds it; [CONTRIBUTING.md](CONTRIBUTING.md#building-a-release-archive) says how to build one on a Mac.

## What a release relies on

In the settings of the project `sakiori-oss/git-intake`:

- *Visibility*: public, with the package registry visible to everyone, so that the release's files download without a token.
- *CI/CD > Variables*: `CUTWATER_GITLAB_TOKEN`, a personal access token with the scope `api` of the group's release service account `sakiori-oss-release`, which has the Maintainer role. It is masked, hidden, protected and scoped to the environments `cutwater-*`, so that only `cutwater-mr` and `cutwater-publish` receive it. Replace it before it expires. The job token would not do: cutwater refuses it, as commits made with it start no pipeline.
- *Repository > Protected branches*: `main`, into which Maintainers may merge and to which no one may push; `cutwater/release`, to which Maintainers may push and force push and into which no one may merge.
- *Repository > Protected tags*: `v*`, which Maintainers may create, the service account among them. A tag, once created, is never moved or deleted.
- *Merge requests*: the merge method *Fast-forward merge*, so that the pipeline of the release merge request has checked the very tree that lands, and *Pipelines must succeed*.
- *CI/CD > Variables > Allow merge request pipelines to access protected variables and runners*: on. GitLab gives that access only to a merge request between two protected branches, which here is the release merge request; without it, its macOS build finds no runner. Every credential is scoped to the environment of the job that uses it, as that pipeline receives the others.
- *CI/CD > Variables > Minimum role to use pipeline variables*: *No one allowed*. No variable of the project or group carries a name that the flow's README, [*What the separation of merge requests and releases relies on*](https://gitlab.com/sakiori-oss/ci#what-the-separation-of-merge-requests-and-releases-relies-on), keeps to the flow.
- *CI/CD > Runners*: the group's Linux runners, and `sakiori-oss-macos`, to which the project is [admitted](https://gitlab.com/sakiori-oss/ci/-/blob/main/docs/macos-runner.md#admitting-a-project): enabled for it, and allowed by the wrapper on the runner's Mac.
- *CI/CD > Auto DevOps*: off.
- *Build > Pipeline schedules*: a weekly schedule on `main`, which runs `advisories`, so that a new RustSec advisory fails without a change.
- The resource groups `cutwater-mr` and `cutwater-publish`, which GitLab creates with the jobs' first run, in the process mode `oldest_first`, set through the API alone (`PUT /projects/:id/resource_groups/:key`).
- The `sub` claim of the project's ID tokens names the project by its id, not its path: `ci_id_token_sub_claim_components` is `["project_id", "ref_type", "ref"]`, set through the API alone (`PUT /projects/:id`, with a JSON body). The path `sakiori-oss/git-intake` once belonged to another project, and GitLab refuses an ID token whose `sub` names such a path, which fails the signature with `id_token_burned_project_path`. The certificate's identity comes from the pipeline's configuration, not from `sub`.

In the settings of the group: *Packages and registries > Duplicate packages*, *Allow duplicates* off in the *Generic* row, so that no later upload replaces a release's file.

## Finishing a release that stopped

- **A build found no runner or failed for a passing reason, such as the network, or `cutwater-publish` failed.** Run the job again in the same pipeline, that of the release commit: no other pipeline builds or publishes the release. `cutwater-publish` keeps what is uploaded already and adds what is missing.
- **The release commit cannot be built because of what it holds.** Running the job again fails the same way. Fix the cause on `main` with a changeset and release the next version; the one that failed is never published. Until the next one is, `cutwater-publish` fails in the pipelines of `main`.
- **`cutwater-publish` refuses a file that the package holds with another checksum.** The archives were built again to other bytes after an interrupted upload. Its message says which package to delete, or, once the GitLab Release exists, how to complete it with the files that are out.
- **`cutwater-publish` fails in a later pipeline of `main`.** It found that the last release is incomplete; its message names the pipeline whose job to run again.
- **A published release is wrong.** Its files are never replaced. Fix it on `main` with a changeset and release the next version.

## Checking a release

The README's [*Verifying the signature*](README.md#verifying-the-signature) shows how anyone checks that this project's pipeline on `main` made a release's files. The certificate also records the commit the pipeline ran on, in Sigstore's *Source Repository Digest* extension (OID 1.3.6.1.4.1.57264.1.13). To tie the files to the commit the tag names, compare the two, in a clone of `https://gitlab.com/sakiori-oss/git-intake`, never of a fork or mirror whose tags may differ:

```sh
git fetch origin tag vX.Y.Z
git rev-parse 'vX.Y.Z^{commit}'
jq -r '.verificationMaterial.certificate.rawBytes' SHA256SUMS.sigstore.json \
  | base64 -d | openssl x509 -inform DER -noout -text | grep -A1 '1.3.6.1.4.1.57264.1.13:'
```

## Raising the shared CI flow and cutwater

`.gitlab-ci.yml` pins one version of the flow in every `include` line of `sakiori-oss/ci`; the group's Renovate bot raises it, with the files that follow it: `rust-toolchain.toml`, `mise.toml` with `mise.lock`, and `.mise/tasks/sakiori-ci-rust.toml`. That version pins the job images, the Rust release and every tool that builds an archive. The version of cutwater stands in the `include` line of its component.

Nothing proposes updates of `Cargo.lock`: update it by hand (`cargo update`), with a changeset; the weekly `advisories` job reports advisories in the meantime.

## Publishing on crates.io

The crate is not on crates.io, and `publish = false` in `Cargo.toml` tells cutwater so. To publish it there:

1. In a merge request, remove `publish = false` and name in `include` what the crate ships: `/src/`, `/Cargo.lock`, `/LICENSE` and `/README.md`. cutwater then publishes the crate with its next release, before it tags the commit.
2. For that first publication, set the variable `CARGO_REGISTRY_TOKEN`, masked, protected and scoped to the environment `cutwater-publish`: a crates.io token with the scopes `publish-new` and `publish-update`. crates.io adds a trusted publisher only to a crate that exists.
3. Then add a GitLab publisher in the crate's settings, with the namespace `sakiori-oss`, the project `git-intake`, the workflow file `.gitlab-ci.yml` and the environment `cutwater-publish`, give cutwater's component the input `crates-io-auth: trusted-publishing`, and delete and revoke the token.
