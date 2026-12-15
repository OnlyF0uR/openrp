#!/bin/sh
# Writes and signs a release's manifests, which the app believes an update by
# (crates/core/src/update.rs):
#
#   UPDATE_SIGNING_KEY_2=<the secret line> UPDATE_SIGNING_KEY=<the old private key, PEM> \
#       sh packaging/manifest.sh <folder of the release's files> <version>
#
# Both hold the same JSON, with the size and SHA-256 of each file the app
# updates itself from, after a first line with its signature:
#
#   <folder>/update-2.manifest  `ml-dsa-87 <hex>`: ML-DSA-87, post-quantum. What
#       the app believes. Its key is made by, and its signing done by,
#       `cargo run -p openrp-core --example release-key`; the public half is
#       packaging/update-key-2.pub, compiled into the app.
#   <folder>/update.manifest    `<hex>`: Ed25519, against packaging/update-key.pub.
#       Only for copies of 0.3.7 and earlier, which believe nothing else and
#       update through it to one that knows the key above. No newer copy reads it.
#
# A release signed with any other key is refused by every installed copy.
set -eu

dir=$(cd "$1" && pwd)
version=$2
here=$(cd "$(dirname "$0")" && pwd)

for key in UPDATE_SIGNING_KEY_2 UPDATE_SIGNING_KEY; do
    if eval "[ -z \"\${$key:-}\" ]"; then
        echo "$key is not set: the release cannot be signed, and no app would take it." >&2
        exit 1
    fi
done
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
printf '%s\n' "$UPDATE_SIGNING_KEY" > "$work/key.pem"

public=$(openssl pkey -in "$work/key.pem" -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d ' \r\n')
if [ "$public" != "$(tr -d ' \r\n' < "$here/update-key.pub")" ]; then
    echo "UPDATE_SIGNING_KEY is not the key in packaging/update-key.pub: no app would take this release." >&2
    exit 1
fi

files=""
for name in openrp-windows-x86_64.exe openrp-linux-x86_64.tar.gz openrp-macos-arm64.tar.gz; do
    if [ ! -f "$dir/$name" ]; then
        echo "The release has no $name." >&2
        exit 1
    fi
    size=$(wc -c < "$dir/$name" | tr -d ' ')
    hash=$(sha256sum "$dir/$name" | cut -c 1-64)
    files="$files${files:+,}\"$name\":{\"size\":$size,\"sha256\":\"$hash\"}"
done
printf '{"version":"%s","files":{%s}}\n' "$version" "$files" > "$work/manifest.json"
openssl pkeyutl -sign -inkey "$work/key.pem" -rawin -in "$work/manifest.json" -out "$work/manifest.sig"
{
    od -An -v -tx1 "$work/manifest.sig" | tr -d ' \r\n'
    echo
    cat "$work/manifest.json"
} > "$dir/update.manifest"
# Read back as 0.3.7 and earlier read it: they can only leave through this file.
openssl pkey -in "$work/key.pem" -pubout -out "$work/public.pem"
head -n 1 "$dir/update.manifest" | fold -w 2 | while read -r byte; do
    printf "\\$(printf '%03o' "0x$byte")"
done > "$work/read.sig"
tail -n +2 "$dir/update.manifest" > "$work/read.json"
if ! openssl pkeyutl -verify -pubin -inkey "$work/public.pem" -rawin -in "$work/read.json" -sigfile "$work/read.sig" > /dev/null; then
    echo "update.manifest does not verify with the old key: copies of 0.3.7 and earlier could not update." >&2
    exit 1
fi
(cd "$here/.." && cargo run --quiet --locked -p openrp-core --example release-key -- "$work/manifest.json" "$dir/update-2.manifest")
echo "Signed version $version: $dir/update-2.manifest, and $dir/update.manifest for copies of 0.3.7 and earlier"
