#!/bin/sh
# Builds the Mac app from the commit of a tag and adds it to that tag's draft release: tools/release_mac.sh v0.1.1
set -e
tag="${1:?Which tag? For example v0.1.1}"
cd "$(dirname "$0")/.."
[ "$(git rev-parse HEAD)" = "$(git rev-parse "$tag^{commit}")" ] && [ -z "$(git status --porcelain .)" ] ||
  { echo "Check out $tag first, without changes of your own."; exit 1; }
(cd app && npx --yes @tauri-apps/cli@2.13.1 build --bundles app,dmg --ci)
mkdir -p target/release-files
file=target/release-files/Bot-Harness-mac-apple-silicon.dmg
cp "target/release/bundle/dmg/Bot Harness_${tag#v}_aarch64.dmg" "$file"
gh release upload "$tag" "$file" --clobber
