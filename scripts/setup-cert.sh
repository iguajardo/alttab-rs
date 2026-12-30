#!/usr/bin/env bash
set -euo pipefail

CERT_NAME="AltTabRS Local Dev"
KEYCHAIN="${HOME}/Library/Keychains/login.keychain-db"

# Fast idempotent check: already present and trusted for code signing.
if security find-identity -v -p codesigning "${KEYCHAIN}" 2>/dev/null | grep -Fq "\"${CERT_NAME}\""; then
    echo "Code signing identity '${CERT_NAME}' is already installed and trusted."
    exit 0
fi

TMP_DIR="$(mktemp -d /tmp/alttab-cert.XXXXXX)"
chmod 700 "${TMP_DIR}"
cleanup() {
    rm -rf "${TMP_DIR}"
}
trap cleanup EXIT

# If the identity already exists in the keychain but is not yet trusted for code signing,
# export the public certificate and apply codeSign trust without regenerating the keypair.
if security find-identity -p codesigning "${KEYCHAIN}" 2>/dev/null | grep -Fq "\"${CERT_NAME}\""; then
    echo "Identity '${CERT_NAME}' exists in keychain but is not yet trusted for code signing."
    security find-certificate -c "${CERT_NAME}" -p "${KEYCHAIN}" > "${TMP_DIR}/cert.pem"
    echo "Requesting macOS trust approval for '${CERT_NAME}' (Touch ID / password)..."
    security add-trusted-cert -p codeSign -k "${KEYCHAIN}" "${TMP_DIR}/cert.pem"
else
    echo "Generating self-signed code signing certificate '${CERT_NAME}'..."
    cat > "${TMP_DIR}/cert.cnf" <<EOF
[ req ]
default_bits       = 2048
distinguished_name = req_dn
x509_extensions    = v3_codesign
prompt             = no

[ req_dn ]
CN = ${CERT_NAME}

[ v3_codesign ]
basicConstraints     = critical, CA:FALSE
keyUsage             = critical, digitalSignature
extendedKeyUsage     = critical, codeSigning
subjectKeyIdentifier = hash
EOF

    openssl req -x509 -newkey rsa:2048 -nodes -days 3650 \
        -config "${TMP_DIR}/cert.cnf" \
        -keyout "${TMP_DIR}/key.pem" \
        -out "${TMP_DIR}/cert.pem" >/dev/null 2>&1

    P12_PASS="$(openssl rand -hex 16)"
    openssl pkcs12 -export \
        -inkey "${TMP_DIR}/key.pem" \
        -in "${TMP_DIR}/cert.pem" \
        -out "${TMP_DIR}/cert.p12" \
        -passout "pass:${P12_PASS}"

    echo "Importing identity into ${KEYCHAIN}..."
    security import "${TMP_DIR}/cert.p12" \
        -k "${KEYCHAIN}" \
        -P "${P12_PASS}" \
        -T /usr/bin/codesign \
        -T /usr/bin/security

    echo "Requesting macOS trust approval for '${CERT_NAME}' (Touch ID / password)..."
    security add-trusted-cert -p codeSign -k "${KEYCHAIN}" "${TMP_DIR}/cert.pem"
fi

if security find-identity -v -p codesigning "${KEYCHAIN}" 2>/dev/null | grep -Fq "\"${CERT_NAME}\""; then
    echo "Certificate '${CERT_NAME}' is ready and trusted for code signing."
else
    echo "Warning: '${CERT_NAME}' was imported but is not yet reported as valid for code signing." >&2
    exit 1
fi
