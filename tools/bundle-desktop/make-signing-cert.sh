#!/usr/bin/env bash
# make-signing-cert.sh - Makes Renderd's free self-signed code signing
# certificate for macOS releases. Run it once.
#
# Why: an ad-hoc signature changes with every build, and macOS forgets the
# Screen Recording and Accessibility permissions each time it changes. A
# self-signed certificate costs nothing and stays the same, so the
# permissions survive updates. It does not replace Apple notarization: the
# first open of a downloaded app still needs right-click, Open (install.sh
# avoids that).
#
# It writes ~/.renderd/renderd-self-signed.p12 and prints the two GitHub
# secrets the release workflow reads: MACOS_SELF_SIGNED_P12 (base64) and
# MACOS_SELF_SIGNED_PASSWORD.
set -euo pipefail

OUT_DIR="${HOME}/.renderd"
P12="${OUT_DIR}/renderd-self-signed.p12"
NAME="Renderd Self-Signed"

if [ -e "${P12}" ]; then
  echo "${P12} exists already. A new certificate makes macOS ask for permissions again." >&2
  exit 1
fi

mkdir -p "${OUT_DIR}"
chmod 700 "${OUT_DIR}"
WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

cat > "${WORK}/cert.cnf" <<CNF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = ${NAME}
[ext]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
CNF

openssl req -x509 -newkey rsa:2048 -nodes -days 7300 \
  -keyout "${WORK}/key.pem" -out "${WORK}/cert.pem" -config "${WORK}/cert.cnf"

PASSWORD="$(openssl rand -hex 16)"
LEGACY=""
# OpenSSL 3 encrypts .p12 files in a way older macOS keychains cannot read.
if openssl version | grep -q '^OpenSSL 3'; then
  LEGACY="-legacy"
fi
# shellcheck disable=SC2086
openssl pkcs12 -export ${LEGACY} -inkey "${WORK}/key.pem" -in "${WORK}/cert.pem" \
  -name "${NAME}" -out "${P12}" -passout "pass:${PASSWORD}"
chmod 600 "${P12}"

echo
echo "Certificate: ${P12}"
echo
echo "Add two repository secrets (Settings, Secrets and variables, Actions):"
echo "  MACOS_SELF_SIGNED_PASSWORD = ${PASSWORD}"
echo "  MACOS_SELF_SIGNED_P12      = the output of: base64 -i \"${P12}\""
echo
echo "With the GitHub CLI:"
echo "  gh secret set MACOS_SELF_SIGNED_PASSWORD --repo Ad1th/Renderd --body '${PASSWORD}'"
echo "  base64 -i \"${P12}\" | gh secret set MACOS_SELF_SIGNED_P12 --repo Ad1th/Renderd"
