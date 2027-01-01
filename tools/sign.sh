#!/usr/bin/env bash
# Signs the Linux launcher of a release: writes <file>.sig, a signature apart from the file with
# the releases' certificate (NewSigningCert.ps1), which the launcher checks before it replaces
# itself. The certificate comes from the environment: SIGNING_PFX (base64) and SIGNING_PASSWORD.
#
#   bash tools/sign.sh <file>
set -euo pipefail
file=$1
: "${SIGNING_PFX:?is not set}" "${SIGNING_PASSWORD:?is not set}"
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
printf '%s' "$SIGNING_PFX" | tr -d '\r\n ' | base64 -d > "$dir/cert.pfx"
# -legacy: Windows protects .pfx files with older ciphers
openssl pkcs12 -legacy -in "$dir/cert.pfx" -passin env:SIGNING_PASSWORD -nodes -out "$dir/key.pem"
openssl smime -sign -binary -md sha256 -outform DER -signer "$dir/key.pem" -inkey "$dir/key.pem" -in "$file" -out "$file.sig"
echo "Signed $file: $(openssl x509 -in "$dir/key.pem" -noout -fingerprint -sha1)"
