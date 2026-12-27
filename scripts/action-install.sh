#!/usr/bin/env bash
# Used by action.yml: downloads schemagap from its release, and compares it with the checksum.
set -euo pipefail
fail() { echo "::error title=schemagap::$1"; exit 3; }
[ "${GITHUB_EVENT_NAME:-}" != pull_request_target ] || fail "schemagap runs the code of the pull request, and pull_request_target would give that code your secrets. Use the pull_request trigger."
case "$RUNNER_OS-$RUNNER_ARCH" in
  Linux-X64) target=x86_64-unknown-linux-musl ;;
  Linux-ARM64) target=aarch64-unknown-linux-musl ;;
  *) fail "this action needs a Linux runner, because the check needs Docker with Linux containers. This one is $RUNNER_OS $RUNNER_ARCH." ;;
esac
version=${VERSION:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$ACTION/Cargo.toml" | head -n 1)}
version=${version#v}
file=schemagap-$target.tar.gz
to=$RUNNER_TEMP/schemagap; mkdir -p "$to"; cd "$to"
gh release download "v$version" --repo "${FROM:-$GITHUB_REPOSITORY}" --pattern "$file" --pattern SHA256SUMS --clobber || fail "cannot download schemagap $version"
grep -F "  $file" SHA256SUMS | sha256sum --check --strict || fail "the download does not match its checksum"
tar -xzf "$file"
./schemagap --version
