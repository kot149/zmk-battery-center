#!/usr/bin/env bash
set -euo pipefail

REPO="kot149/zmk-battery-center"
APP_NAME="zmk-battery-center"

echo "Starting zmk-battery-center installation..."

TMP_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "${TMP_DIR}"
}
trap cleanup EXIT

echo "Fetching the latest version..."
RELEASE_JSON="$(curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest")"
LATEST_TAG="$(printf '%s\n' "${RELEASE_JSON}" | grep '"tag_name":' | head -1 | sed -E 's/.*"tag_name": "([^"]+)".*/\1/')"

if [[ -z "${LATEST_TAG}" ]]; then
  echo "Error: Could not fetch the latest release tag." >&2
  exit 1
fi

VERSION="${LATEST_TAG#v}"
echo "Latest version: ${VERSION}"

ARCH=$(uname -m)
case "${ARCH}" in
x86_64)
  DEB_ARCH="amd64"
  RPM_ARCH="x86_64"
  APPIMAGE_ARCH="amd64"
  ;;
aarch64 | arm64)
  DEB_ARCH="arm64"
  RPM_ARCH="aarch64"
  APPIMAGE_ARCH="aarch64"
  ;;
*)
  echo "Error: Unsupported architecture: ${ARCH}" >&2
  exit 1
  ;;
esac

RPM_FILENAME="${APP_NAME}-${VERSION}-1.${RPM_ARCH}.rpm"
DEB_FILENAME="${APP_NAME}_${VERSION}_${DEB_ARCH}.deb"
APPIMAGE_FILENAME="${APP_NAME}_${VERSION}_${APPIMAGE_ARCH}.AppImage"

if [[ ! -c /dev/tty ]] || [[ ! -r /dev/tty ]]; then
  echo "Error: This installer needs an interactive terminal (e.g. run it in a terminal window)." >&2
  exit 1
fi

echo ""
echo "Select package format:"
echo "  1) AppImage  — no sudo; installs to ~/.local/bin/${APP_NAME}.AppImage"
echo "  2) Debian     — sudo; .deb for Debian, Ubuntu, and derivatives"
echo "  3) RPM         — sudo; .rpm for Fedora, RHEL, openSUSE, etc."
echo ""
choice=""
read -r -p "Enter 1–3 [1]: " choice < /dev/tty || true
choice="${choice:-1}"
case "${choice}" in
1) FORMAT="appimage" ;;
2) FORMAT="deb" ;;
3) FORMAT="rpm" ;;
*)
  echo "Error: Invalid choice: ${choice}" >&2
  exit 1
  ;;
esac

download() {
  local url="$1"
  local out="$2"
  echo "Downloading: ${url}"
  curl -fsSL -o "${out}" "${url}"
}

release_url() {
  local filename="$1"
  echo "https://github.com/${REPO}/releases/download/${LATEST_TAG}/${filename}"
}

verify_checksum() {
  local file_path="$1"
  local filename="$2"
  local asset_digest
  asset_digest="$(
    printf '%s\n' "${RELEASE_JSON}" |
      awk -v filename="${filename}" '
        { json = json "\n" $0 }
        END {
          for (i = 1; i <= length(json); i++) {
            character = substr(json, i, 1)
            if (in_string) {
              if (escaped) {
                token = token character
                escaped = 0
              } else if (character == "\\") {
                escaped = 1
              } else if (character == "\"") {
                in_string = 0
                next_character = i + 1
                while (substr(json, next_character, 1) ~ /[[:space:]]/) next_character++
                if (substr(json, next_character, 1) == ":") {
                  key[depth] = token
                } else if (key[depth] != "") {
                  if (key[depth] == "name") name[depth] = token
                  if (key[depth] == "digest") digest[depth] = token
                  delete key[depth]
                }
              } else {
                token = token character
              }
              continue
            }
            if (character == "\"") {
              in_string = 1
              token = ""
            } else if (character == "{") {
              depth++
              delete key[depth]
              delete name[depth]
              delete digest[depth]
            } else if (character == "}") {
              if (name[depth] == filename) {
                print digest[depth]
                exit
              }
              delete key[depth]
              delete name[depth]
              delete digest[depth]
              depth--
            } else if (character == ",") {
              delete key[depth]
            }
          }
        }
      '
  )"
  if ! printf '%s\n' "${asset_digest}" | grep -Eq '^sha256:[0-9a-fA-F]{64}$'; then
    echo "Error: no valid SHA-256 digest available for ${filename}." >&2
    return 1
  fi

  local expected_hash
  expected_hash="$(printf '%s\n' "${asset_digest#sha256:}" | tr '[:upper:]' '[:lower:]')"
  local actual_hash
  actual_hash="$(sha256sum "${file_path}" | awk '{print $1}')"
  if [[ "${expected_hash}" != "${actual_hash}" ]]; then
    echo "Error: checksum mismatch for ${filename}. Aborting." >&2
    exit 1
  fi
  echo "Checksum verified."
}

register_appimage() {
  local dest="$1"
  local data_dir="${XDG_DATA_HOME:-${HOME}/.local/share}"
  local desktop="${data_dir}/applications/${APP_NAME}.desktop"
  local icon="${data_dir}/icons/${APP_NAME}.png"

  # The top-level AppImage entries are symlinks. Extract their targets directly.
  local desktop_path="usr/share/applications/${APP_NAME}.desktop"
  local icon_path="usr/share/icons/hicolor/256x256@2/apps/${APP_NAME}.png"
  (
    cd "${TMP_DIR}"
    "${dest}" --appimage-extract "${desktop_path}" >/dev/null
    "${dest}" --appimage-extract "${icon_path}" >/dev/null
  )

  # Exec arguments are unescaped twice: first as a desktop string, then as a command line.
  local exec_path
  exec_path=$(printf '%s' "${dest}" | sed 's/["`$\\]/\\&/g; s/\\/\\\\/g; s/%/%%/g')
  EXEC_LINE="Exec=\"${exec_path}\"" ICON_LINE="Icon=${icon//\\/\\\\}" \
    awk '
      /^Exec=/ { $0 = ENVIRON["EXEC_LINE"] }
      /^Icon=/ { $0 = ENVIRON["ICON_LINE"] }
      { print }
    ' "${TMP_DIR}/squashfs-root/${desktop_path}" > "${TMP_DIR}/${APP_NAME}.desktop"

  mkdir -p "${data_dir}/applications" "${data_dir}/icons"
  mv "${TMP_DIR}/squashfs-root/${icon_path}" "${icon}"
  mv "${TMP_DIR}/${APP_NAME}.desktop" "${desktop}"
  echo "Installed launcher to: ${desktop}"
  echo "Run: \"${dest}\""
}

install_appimage() {
  local out="${TMP_DIR}/${APPIMAGE_FILENAME}"
  download "$(release_url "${APPIMAGE_FILENAME}")" "${out}"
  verify_checksum "${out}" "${APPIMAGE_FILENAME}"
  local bin_dir="${HOME}/.local/bin"
  local dest="${bin_dir}/${APP_NAME}.AppImage"
  mkdir -p "${bin_dir}"
  mv "${out}" "${dest}"
  chmod +x "${dest}"
  echo "Installed AppImage to: ${dest}"
  register_appimage "${dest}"
}

install_deb() {
  if ! command -v apt-get >/dev/null 2>&1; then
    echo "Error: apt-get not found. Install on Debian/Ubuntu, or choose AppImage/RPM for other systems." >&2
    exit 1
  fi
  local out="${TMP_DIR}/${DEB_FILENAME}"
  download "$(release_url "${DEB_FILENAME}")" "${out}"
  verify_checksum "${out}" "${DEB_FILENAME}"
  echo "Installing .deb (requires sudo)..."
  sudo apt-get install -y "${out}"
  local executable_path
  executable_path="$(command -v "${APP_NAME}" 2>/dev/null || true)"
  if [[ -n "${executable_path}" ]]; then
    echo "Installed Debian package. Executable: ${executable_path}"
  else
    echo "Installed Debian package. Launch ${APP_NAME} from your app menu."
  fi
}

install_rpm() {
  local out="${TMP_DIR}/${RPM_FILENAME}"
  download "$(release_url "${RPM_FILENAME}")" "${out}"
  verify_checksum "${out}" "${RPM_FILENAME}"
  echo "Installing .rpm (requires sudo)..."
  if command -v dnf >/dev/null 2>&1; then
    sudo dnf install -y "${out}"
  elif command -v yum >/dev/null 2>&1; then
    sudo yum install -y "${out}"
  elif command -v zypper >/dev/null 2>&1; then
    sudo zypper --non-interactive install -y "${out}"
  elif command -v rpm >/dev/null 2>&1; then
    sudo rpm -Uvh "${out}"
  else
    echo "Error: No supported RPM installer found (dnf, yum, zypper, or rpm)." >&2
    exit 1
  fi
  local executable_path
  executable_path="$(command -v "${APP_NAME}" 2>/dev/null || true)"
  if [[ -n "${executable_path}" ]]; then
    echo "Installed RPM package. Executable: ${executable_path}"
  else
    echo "Installed RPM package. Launch ${APP_NAME} from your app menu."
  fi
}

case "${FORMAT}" in
appimage) install_appimage ;;
deb) install_deb ;;
rpm) install_rpm ;;
esac

echo "✅ Installation completed successfully."
