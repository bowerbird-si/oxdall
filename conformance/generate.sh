#!/usr/bin/env sh
# Rehearse the synthetic cutover cases against the pinned PHP migration/seed.
# An optional output path retains the populated snapshot for Rust integration tests.
set -eu
dir=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
upstream=1d1f324bf552420e8aa05ea57762b10ffadd241b
scratch=$(mktemp -d)
php_bin=${PHP_BIN:-php}
trap 'rm -rf "$scratch"' EXIT
curl -fsSL "https://codeload.github.com/linuxserver/Heimdall/tar.gz/$upstream" -o "$scratch/source.tar.gz"
tar -xzf "$scratch/source.tar.gz" --strip-components=1 -C "$scratch"
(
    cd "$scratch"
    # Run the migrations and seeders, without the provider that downloads apps
    # or starts refresh jobs. The migrations, seeders and framework are unmodified.
    sed -i '/AppServiceProvider::class/d' bootstrap/providers.php
    touch database/oxdall-oracle.sqlite
    DB_CONNECTION=sqlite DB_DATABASE=oxdall-oracle.sqlite APP_ENV=testing APP_DEBUG=false \
        APP_KEY=base64:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA= "$php_bin" artisan migrate --seed --force
)
"$php_bin" "$dir/php/generate.php" "$scratch/database/oxdall-oracle.sqlite"
if [ "$#" -gt 0 ]; then
    # The optional snapshot is disposable, not a normative checked-in fixture.
    cp "$scratch/database/oxdall-oracle.sqlite" "$1"
fi
