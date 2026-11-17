#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Build Beacon's Flatpak, sign it and publish it to the self-hosted repo.
#
#   BEACON_GPG_KEY=KEYID BEACON_PUBLISH_DEST=user@host:/mnt/data/flatpak \
#       build-aux/publish.sh
#
# BEACON_GPG_KEY       the repo's signing key (its ID or fingerprint)
# BEACON_PUBLISH_DEST  rsync destination of the site root: it gets repo/,
#                      beacon.flatpakrepo and com.theoforger.Beacon.flatpakref
# BEACON_REPO_URL      the site's public address
#                      (default https://flatpak.theoforger.com)
#
# repo/ at the top of the checkout is the repo's history: each run adds a
# build to it and keeps the last three. Keep it between runs; if it is lost,
# rsync it back from the server first.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
key=${BEACON_GPG_KEY:?set BEACON_GPG_KEY to the repo signing key}
dest=${BEACON_PUBLISH_DEST:?set BEACON_PUBLISH_DEST, e.g. user@host:/mnt/data/flatpak}
url=${BEACON_REPO_URL:-https://flatpak.theoforger.com}
app=com.theoforger.Beacon
branch=stable
repo=$root/repo

cd "$root"

# Build and commit, unsigned: the Builder Flatpak cannot reach the host's
# gpg-agent, so the commits are signed on the host below.
flatpak run org.flatpak.Builder --repo="$repo" --default-branch="$branch" \
    --force-clean build-flatpak "build-aux/$app.json"

flatpak build-sign --gpg-sign="$key" "$repo" "$app" "$branch"
for extension in Locale Debug; do
    if ostree --repo="$repo" rev-parse "runtime/$app.$extension/$(flatpak --default-arch)/$branch" >/dev/null 2>&1; then
        flatpak build-sign --runtime --gpg-sign="$key" "$repo" "$app.$extension" "$branch"
    fi
done

# Summary, AppStream data (what GNOME Software shows) and static deltas, all
# signed; builds older than the last three are pruned.
flatpak build-update-repo --gpg-sign="$key" --generate-static-deltas \
    --prune --prune-depth=3 --default-branch="$branch" --title=Beacon "$repo"

# The files that add the repo and install the app, with the public key.
site=$(mktemp -d)
trap 'rm -rf "$site"' EXIT
gpg_key=$(gpg --export "$key" | base64 -w0)
cat >"$site/beacon.flatpakrepo" <<EOF
[Flatpak Repo]
Title=Beacon
Url=$url/repo/
Homepage=https://github.com/theoforger/beacon
Comment=Builds of Beacon, a podcast app for GNOME
DefaultBranch=$branch
GPGKey=$gpg_key
EOF
cat >"$site/$app.flatpakref" <<EOF
[Flatpak Ref]
Name=$app
Branch=$branch
Title=Beacon
Url=$url/repo/
SuggestRemoteName=beacon
RuntimeRepo=https://dl.flathub.org/repo/flathub.flatpakrepo
IsRuntime=false
GPGKey=$gpg_key
EOF

# Objects first, so the live summary never names files not yet uploaded;
# then the summary and refs, deleting what the prune removed.
rsync -a --exclude='/summary*' --exclude='/summaries' --exclude='/refs' \
    --exclude='/config' "$repo/" "$dest/repo/"
rsync -a --delete "$repo/" "$dest/repo/"
rsync -a "$site/" "$dest/"

echo "Published. Install with: flatpak install $url/$app.flatpakref"
