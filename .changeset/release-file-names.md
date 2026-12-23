---
"git-intake": minor
---

**Breaking:** the files of a release have new names and addresses. An archive is `git-intake-X.Y.Z-<target>.tar.gz`, without a `v` before the version, at `https://gitlab.com/sakiori-oss/git-intake/-/releases/vX.Y.Z/downloads/<file>`, without `binaries/`. `SHA256SUMS` holds the checksum of every archive and `SHA256SUMS.sigstore.json` its signature; no archive has a checksum file or a signature of its own any more, and the certificate of the signature names the branch `main` instead of the release's tag. mise and cargo-binstall find the new names by themselves; a script that downloads an archive needs the new address. The archives also hold `README.md`. There is no archive for Macs with an Intel processor any more: build git-intake from source there, or stay on 0.7.2.
