#!/bin/sh
set -eu

# Usage: scripts/sign-macos.sh <path/to/Bremen.app>
#
# Signs the bundle that scripts/build-macos.sh assembled. macOS ties folder
# access to the signature's designated requirement, which names the signing
# certificate, so access granted once survives rebuilds and updates only while
# the same certificate signs every build.
#
# APP_SIGN_IDENTITY names the identity by its common name or SHA-1 hash. When
# it is set, the keychain must hold that identity, trusted or not, or signing
# fails: the release workflow sets it, and an ad hoc release would lose folder
# access after every update. Unset, the script uses product.json's
# signing_identity ("Bremen Dev") when the keychain trusts it, and otherwise
# signs ad hoc, so macOS asks for folder access again after each build. To
# create the local identity once, keeping the key out of the repository:
#
#   openssl req -x509 -newkey rsa:2048 -nodes -keyout key.pem -out cert.pem -days 3650 -subj "/CN=Bremen Dev" -addext "keyUsage=critical,digitalSignature" -addext "extendedKeyUsage=critical,codeSigning"
#   openssl pkcs12 -export -legacy -inkey key.pem -in cert.pem -name "Bremen Dev" -passout pass:bremen -out bremen-dev.p12
#   security import bremen-dev.p12 -k ~/Library/Keychains/login.keychain-db -P bremen -T /usr/bin/codesign
#   security set-key-partition-list -S apple-tool:,apple:,codesign: -s -l "Bremen Dev" ~/Library/Keychains/login.keychain-db
#   security add-trusted-cert -r trustRoot -p codeSign -k ~/Library/Keychains/login.keychain-db cert.pem
#   rm key.pem bremen-dev.p12
#
# The release certificate is made the same way and kept in the
# APP_SIGN_CERTIFICATE secret (.github/workflows/release.yml). A Developer ID
# certificate would replace it here, with --options runtime and a timestamp,
# followed by notarization; switching certificates asks every user for folder
# access once more.
cd "$(dirname "$0")/.."
app=${1:?Usage: scripts/sign-macos.sh <path/to/Bremen.app>}
if [ -n "${APP_SIGN_IDENTITY-}" ]; then
  identity=$APP_SIGN_IDENTITY
  security find-identity -p codesigning | grep -qF "$identity" ||
    { printf '%s\n' "No \"$identity\" signing identity in the keychain." >&2; exit 1; }
else
  identity=$(python3 -I -c 'import json; print(json.load(open("product.json"))["signing_identity"])')
  if ! security find-identity -v -p codesigning | grep -qF "\"$identity\""; then
    printf '%s\n' "No \"$identity\" signing identity; signing ad hoc, so macOS asks for folder access again after each build." >&2
    identity=-
  fi
fi
codesign --force --sign "$identity" --timestamp=none "$app"
