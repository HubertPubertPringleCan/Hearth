#!/bin/bash
# Sign the build GitHub made of a commit, and publish it. Run it after `git push`:
#
#   bash tools/publish.sh [COMMIT]        (the newest commit here, unless told otherwise)
#
# The signing key stays on this computer; its passphrase is asked for by ssh-keygen. Hearth only
# installs updates signed with a key listed in release-keys.pub, whatever GitHub says.
set -euo pipefail
if [ -e /.flatpak-info ]; then exec flatpak-spawn --host bash "$(readlink -f "$0")" "$@"; fi
PATH="$PATH:$HOME/.local/bin"
cd "$(dirname "$(readlink -f "$0")")/.."
REPO="HubertPubertPringleCan/Hearth"
KEY="${HEARTH_RELEASE_KEY:-$HOME/.ssh/hearth_release}"
FILE="Hearth-Linux-x86_64.AppImage"
stop() { echo "✖ $*" >&2; exit 1; }

COMMIT="$(git rev-parse --verify "${1:-HEAD}^{commit}")"
VERSION="$(git show "$COMMIT:app/Cargo.toml" | grep -m1 '^version' | cut -d'"' -f2)"
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || stop "Couldn't read the version of that commit."
[ -f "$KEY" ] && [ -f "$KEY.pub" ] || stop "There's no signing key at $KEY."
git show "$COMMIT:app/release-keys.pub" | grep -qF "$(cut -d' ' -f1,2 "$KEY.pub")" || stop "That commit doesn't list your signing key in release-keys.pub."
if gh release view "v$VERSION" -R "$REPO" >/dev/null 2>&1; then stop "Hearth $VERSION is already published. Give this one a new version first."; fi
echo "Hearth $VERSION, commit ${COMMIT:0:7}"

echo "1/4 Waiting for GitHub's build…"
RUN=""
for _ in $(seq 30); do
  RUN="$(gh run list -R "$REPO" --commit "$COMMIT" --event push --json databaseId,headSha -q "[.[]|select(.headSha==\"$COMMIT\")][0].databaseId // empty")"
  [ -n "$RUN" ] && break
  sleep 5
done
[ -n "$RUN" ] || stop "GitHub has no build of that commit. Was it pushed?"
gh run watch "$RUN" -R "$REPO" --exit-status --interval 10 >/dev/null || stop "The build failed: https://github.com/$REPO/actions/runs/$RUN"
# The commit's number covers every line of it, the build steps too. The only other thing that
# could change the result is the computer it ran on: it must be one of GitHub's own.
[ "$(gh api "repos/$REPO/actions/runs/$RUN/jobs" -q '[.jobs[].runner_group_name]|unique|join(",")')" = "GitHub Actions" ] || stop "That build didn't run on GitHub's own computers, so it won't be signed."

echo "2/4 Fetching it…"
DIR="$(mktemp -d)"
trap 'rm -rf "$DIR"' EXIT
gh run download "$RUN" -R "$REPO" -n hearth-linux -D "$DIR"
[ -f "$DIR/$FILE" ] || stop "The build has no $FILE."
chmod 755 "$DIR/$FILE"
SHA="$(sha256sum "$DIR/$FILE" | cut -d' ' -f1)"
SIZE="$(stat -c%s "$DIR/$FILE")"

echo "3/4 Signing it (type your signing key's passphrase if asked)…"
printf 'hearth update\nversion %s\nurl %s\nsha256 %s\nsize %s\n' "$VERSION" "$FILE" "$SHA" "$SIZE" > "$DIR/text"
ssh-keygen -q -Y sign -f "$KEY" -n hearth-update < "$DIR/text" > "$DIR/sig" || stop "It wasn't signed, so nothing was published."
printf '{"version":"%s","url":"%s","sha256":"%s","size":%s,"signature":"%s"}\n' \
  "$VERSION" "$FILE" "$SHA" "$SIZE" "$(sed ':a;N;$!ba;s/\n/\\n/g' "$DIR/sig")" > "$DIR/latest.json"
# The new Hearth itself has the last word: would it accept this?
"$DIR/$FILE" --check-release "$DIR/latest.json" "$DIR/$FILE" || stop "The new version doesn't accept its own signature, so nothing was published."

echo "4/4 Publishing…"
NOTES="Hearth $VERSION, Linux x86_64 AppImage, built from commit ${COMMIT:0:7}. Make it executable (chmod +x) and run it."
cp "$DIR/$FILE" "$DIR/Hearth-$VERSION-Linux-x86_64.AppImage"
gh release create "v$VERSION" "$DIR/Hearth-$VERSION-Linux-x86_64.AppImage" -R "$REPO" --target "$COMMIT" --title "Hearth $VERSION for Linux" --notes "$NOTES" --latest=false
gh release delete latest -R "$REPO" --cleanup-tag --yes || true
gh release create latest "$DIR/$FILE" "$DIR/latest.json" -R "$REPO" --target "$COMMIT" --title "Hearth $VERSION for Linux (latest)" --notes "$NOTES" --latest
echo "✔ Hearth $VERSION is out."
