#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
EVENT_NAME="${GITHUB_EVENT_NAME:-}"
REF="${GITHUB_REF:-}"
REF_NAME="${GITHUB_REF_NAME:-}"
EXPLICIT_TAG=""

while [ "$#" -gt 0 ]; do
  case "$1" in
    --repo-root)
      REPO_ROOT="$2"
      shift 2
      ;;
    --event-name)
      EVENT_NAME="$2"
      shift 2
      ;;
    --ref)
      REF="$2"
      shift 2
      ;;
    --ref-name)
      REF_NAME="$2"
      shift 2
      ;;
    --tag)
      EXPLICIT_TAG="$2"
      shift 2
      ;;
    -h|--help)
      cat <<'EOF'
Usage: verify-release-version.sh [options]

Verifies release ref eligibility, tag match, and version parity across
Cargo.toml, assets/windows/mdx.iss, and README.md.

Options:
  --repo-root <path>    Repository root directory (default: script parent)
  --event-name <name>   GitHub Actions event name (default: $GITHUB_EVENT_NAME)
  --ref <ref>           GitHub Actions ref (default: $GITHUB_REF)
  --ref-name <name>     GitHub Actions ref name (default: $GITHUB_REF_NAME)
  --tag <tag>           Explicit release tag to verify (e.g. v0.2.0)
EOF
      exit 0
      ;;
    *)
      echo "Unknown argument: $1" >&2
      exit 1
      ;;
  esac
done

CARGO_TOML="$REPO_ROOT/Cargo.toml"
ISS_FILE="$REPO_ROOT/assets/windows/mdx.iss"
README_FILE="$REPO_ROOT/README.md"

for required_file in "$CARGO_TOML" "$ISS_FILE" "$README_FILE"; do
  if [ ! -f "$required_file" ]; then
    echo "Required file not found: $required_file" >&2
    exit 1
  fi
done

PKG_VER=$(awk '
  /^\[package\][[:space:]]*$/ { in_pkg = 1; next }
  /^\[/ { in_pkg = 0 }
  in_pkg && /^version[[:space:]]*=/ {
    sub(/^[^"]*"/, "")
    sub(/".*$/, "")
    print
    exit
  }
' "$CARGO_TOML" | tr -d '\r')

if [ -z "$PKG_VER" ]; then
  echo "Failed to parse [package].version from $CARGO_TOML" >&2
  exit 1
fi

EXPECTED_TAG="v${PKG_VER}"

CHECK_MAIN_ANCESTRY=0

# Guard workflow_dispatch refs: only refs/heads/main and refs/tags/v* are allowed.
if [ "$EVENT_NAME" = "workflow_dispatch" ]; then
  case "$REF" in
    refs/heads/main)
      TAG="$EXPECTED_TAG"
      ;;
    refs/tags/v*)
      TAG="${REF_NAME:-${REF#refs/tags/}}"
      CHECK_MAIN_ANCESTRY=1
      ;;
    *)
      echo "Ref '${REF:-<unset>}' is not allowed for workflow_dispatch releases. Dispatch from 'refs/heads/main' or a 'refs/tags/v*' tag." >&2
      exit 1
      ;;
  esac
elif [ -n "$EXPLICIT_TAG" ]; then
  TAG="$EXPLICIT_TAG"
elif [ "$EVENT_NAME" = "push" ]; then
  case "$REF" in
    refs/tags/v*)
      TAG="${REF_NAME:-${REF#refs/tags/}}"
      CHECK_MAIN_ANCESTRY=1
      ;;
    *)
      TAG="${REF_NAME:-${REF#refs/tags/}}"
      ;;
  esac
else
  TAG="$EXPECTED_TAG"
fi

if [ "$TAG" != "$EXPECTED_TAG" ]; then
  echo "Tag '$TAG' does not match Cargo.toml version '$EXPECTED_TAG'." >&2
  exit 1
fi

if [ "$CHECK_MAIN_ANCESTRY" -eq 1 ]; then
  if ! git -C "$REPO_ROOT" rev-parse --verify --quiet origin/main >/dev/null; then
    echo "Cannot verify ancestry for tag '$TAG': remote tracking branch 'origin/main' not found. Fetch 'origin/main' history (e.g. 'git fetch origin main' or checkout with 'fetch-depth: 0')." >&2
    exit 1
  fi
  if ! git -C "$REPO_ROOT" merge-base --is-ancestor HEAD origin/main; then
    HEAD_SHA=$(git -C "$REPO_ROOT" rev-parse --short HEAD 2>/dev/null || echo "HEAD")
    echo "Tag '$TAG' ($HEAD_SHA) is not an ancestor of 'origin/main'. Merge the release commit into 'main' before tagging or dispatching a release." >&2
    exit 1
  fi
fi

# Compute expected 4-part numeric version for Inno Setup (matches tools/package-windows.ps1).
BASE_VER="${PKG_VER%%-*}"
IFS='.' read -r -a VER_PARTS <<< "$BASE_VER"
NUMERIC_PARTS=()
for part in "${VER_PARTS[@]}"; do
  if [[ "$part" =~ ^[0-9]+$ ]]; then
    NUMERIC_PARTS+=("$part")
  fi
done
while [ "${#NUMERIC_PARTS[@]}" -lt 4 ]; do
  NUMERIC_PARTS+=("0")
done
EXPECTED_NUMERIC="${NUMERIC_PARTS[0]}.${NUMERIC_PARTS[1]}.${NUMERIC_PARTS[2]}.${NUMERIC_PARTS[3]}"

ISS_APP_VERSION=$(awk '
  /^[[:space:]]*#define[[:space:]]+AppVersion[[:space:]]+"/ {
    sub(/^[^"]*"/, "")
    sub(/".*$/, "")
    print
    exit
  }
' "$ISS_FILE" | tr -d '\r')

ISS_APP_VERSION_NUMERIC=$(awk '
  /^[[:space:]]*#define[[:space:]]+AppVersionNumeric[[:space:]]+"/ {
    sub(/^[^"]*"/, "")
    sub(/".*$/, "")
    print
    exit
  }
' "$ISS_FILE" | tr -d '\r')

if [ "$ISS_APP_VERSION" != "$PKG_VER" ]; then
  echo "Version mismatch in assets/windows/mdx.iss: AppVersion is '${ISS_APP_VERSION:-<missing>}', expected '${PKG_VER}' (from Cargo.toml)." >&2
  exit 1
fi

if [ "$ISS_APP_VERSION_NUMERIC" != "$EXPECTED_NUMERIC" ]; then
  echo "Version mismatch in assets/windows/mdx.iss: AppVersionNumeric is '${ISS_APP_VERSION_NUMERIC:-<missing>}', expected '${EXPECTED_NUMERIC}' (from Cargo.toml ${PKG_VER})." >&2
  exit 1
fi

# Verify README.md release package filenames match the current release version.
EXPECTED_README_ASSETS=(
  "mdx-${EXPECTED_TAG}-windows-x86_64-setup.exe"
  "mdx-${EXPECTED_TAG}-windows-x86_64.zip"
  "mdx-${EXPECTED_TAG}-macos-aarch64.dmg"
  "mdx-${EXPECTED_TAG}-macos-x86_64.dmg"
  "mdx-${EXPECTED_TAG}-linux-x86_64.tar.gz"
)

for asset in "${EXPECTED_README_ASSETS[@]}"; do
  if ! grep -Fq -- "$asset" "$README_FILE"; then
    echo "Version mismatch in README.md: missing expected release package filename '${asset}'." >&2
    exit 1
  fi
done

STALE_ASSETS=$(grep -Eo 'mdx-v[^[:space:]`)"'\'']+' "$README_FILE" | grep -Fv -- "mdx-${EXPECTED_TAG}-" || true)
if [ -n "$STALE_ASSETS" ]; then
  echo "Version mismatch in README.md: found release package filename(s) not matching '${EXPECTED_TAG}':" >&2
  printf '%s\n' "$STALE_ASSETS" >&2
  exit 1
fi

if [ -n "${GITHUB_OUTPUT:-}" ]; then
  echo "tag=$TAG" >> "$GITHUB_OUTPUT"
  echo "version=$PKG_VER" >> "$GITHUB_OUTPUT"
fi

echo "Verified release version parity: tag=${TAG}, version=${PKG_VER}, numeric=${EXPECTED_NUMERIC}"
