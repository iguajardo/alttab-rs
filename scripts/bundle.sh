#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
BUNDLE_DIR="${PROJECT_DIR}/target/bundle/AltTabRS.app"
CONTENTS_DIR="${BUNDLE_DIR}/Contents"
MACOS_DIR="${CONTENTS_DIR}/MacOS"
INSTALL_DIR="${HOME}/Applications"
INSTALL_BUNDLE="${INSTALL_DIR}/AltTabRS.app"

echo "Building alttab-rs release binary..."
if ! cargo build --manifest-path "${PROJECT_DIR}/Cargo.toml" --release --offline; then
    cargo build --manifest-path "${PROJECT_DIR}/Cargo.toml" --release
fi

echo "Assembling app bundle at ${BUNDLE_DIR}..."
rm -rf "${BUNDLE_DIR}"
mkdir -p "${MACOS_DIR}"

cp "${PROJECT_DIR}/target/release/alttab-rs" "${MACOS_DIR}/alttab-rs"
chmod +x "${MACOS_DIR}/alttab-rs"

cat > "${CONTENTS_DIR}/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleExecutable</key>
    <string>alttab-rs</string>
    <key>CFBundleIdentifier</key>
    <string>com.local.alttab-rs</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>AltTabRS</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>0.1.0</string>
    <key>CFBundleVersion</key>
    <string>1</string>
    <key>LSMinimumSystemVersion</key>
    <string>14.0</string>
    <key>LSUIElement</key>
    <true/>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
PLIST

echo "Linting Info.plist..."
plutil -lint "${CONTENTS_DIR}/Info.plist"

CERT_NAME="AltTabRS Local Dev"
if security find-identity -v -p codesigning "${HOME}/Library/Keychains/login.keychain-db" 2>/dev/null | grep -Fq "\"${CERT_NAME}\""; then
    echo "Signing bundle with persistent local identity '${CERT_NAME}' (Hardened Runtime)..."
    codesign --force --deep --options runtime --sign "${CERT_NAME}" --identifier com.local.alttab-rs "${BUNDLE_DIR}"
else
    echo "Trusted identity '${CERT_NAME}' not found (run 'bash scripts/setup-cert.sh' once to preserve TCC permissions across rebuilds); falling back to ad-hoc signing..."
    codesign --force --deep --sign - --identifier com.local.alttab-rs "${BUNDLE_DIR}"
fi

echo "Verifying build signature..."
codesign --verify --deep --strict "${BUNDLE_DIR}"

echo "Installing bundle to ${INSTALL_BUNDLE}..."
mkdir -p "${INSTALL_DIR}"
rm -rf "${INSTALL_BUNDLE}"
cp -R "${BUNDLE_DIR}" "${INSTALL_BUNDLE}"

echo "Verifying installed bundle signature..."
codesign --verify --deep --strict "${INSTALL_BUNDLE}"

echo "Bundle ready and installed: ${INSTALL_BUNDLE}"
