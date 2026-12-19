#!/usr/bin/env bash
# Runs the tests with the oldest git the README supports, which it builds from
# source into target/ on first use. The version and the SHA-256 of its source
# archive are pinned here.
set -euo pipefail

version=2.43.0
sha256=5446603e73d911781d259e565750dcd277a42836c8e392cac91cf137aa9b76ec

cd "$(dirname "$0")/../.."
prefix="$PWD/target/git-$version"
if [ ! -x "$prefix/bin/git" ]; then
  src=$(mktemp -d)
  trap 'rm -rf "$src"' EXIT
  curl --fail --silent --show-error --location --proto '=https' --output "$src/git.tar.xz" \
    "https://www.kernel.org/pub/software/scm/git/git-$version.tar.xz"
  # macOS before 15 has shasum and no sha256sum.
  if command -v sha256sum > /dev/null; then
    echo "$sha256  $src/git.tar.xz" | sha256sum --check --strict -
  else
    echo "$sha256  $src/git.tar.xz" | shasum -a 256 --check --strict -
  fi
  tar -C "$src" -xJf "$src/git.tar.xz"
  make -C "$src/git-$version" -j"$(getconf _NPROCESSORS_ONLN)" prefix="$prefix" \
    NO_GETTEXT=YesPlease NO_TCLTK=YesPlease NO_PERL=YesPlease NO_PYTHON=YesPlease install > /dev/null
fi
export PATH="$prefix/bin:$PATH"
git --version | grep -Fqx "git version $version"
cargo nextest run --workspace --locked
