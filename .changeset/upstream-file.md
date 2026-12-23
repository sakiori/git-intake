---
"git-intake": patch
---

`record = { file = "…", releases = "v*" }` of an upstream names a file, the upstream file, that says which release of the upstream the code contains and up to which commit it was taken, so that a release tool such as cutwater computes versions from it. Every update commits it, in push mode and in merge-request mode and after a catch-up merge, and `sync`, `land` and `finish` compare it with the upstream's tags and correct a wrong one before the update lands. `git intake record` writes it for a repository that starts to keep one, and `git intake record --check` and `git intake verify` fail when it does not match the code.

`sync` now removes the branch a closed merge request of the update left when its head is a catch-up merge. Until now it stopped with an error there until someone deleted the branch.
