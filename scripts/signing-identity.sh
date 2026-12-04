#!/usr/bin/env bash
# Prints the identity this Mac's everyday builds are signed with, the first of:
#   1. CODE_SIGN_IDENTITY in apps/macos/Signing.local.xcconfig
#   2. the "Local Development" certificate, when the keychain has it
#   3. "-" (ad hoc: no certificate needed, e.g. on CI)
set -euo pipefail
CONF="$(cd "$(dirname "$0")/.." && pwd)/apps/macos/Signing.local.xcconfig"
NAME="Local Development"

ident=""
if [ -f "$CONF" ]; then
  ident=$(sed -nE 's/^[[:space:]]*CODE_SIGN_IDENTITY[[:space:]]*=[[:space:]]*(.*[^[:space:]])[[:space:]]*$/\1/p' "$CONF" | tail -1)
fi
if [ -z "$ident" ]; then
  valid=$(security find-identity -v -p codesigning 2>/dev/null || true)
  case "$valid" in *"\"$NAME\""*) ident=$NAME ;; esac
fi
echo "${ident:--}"
