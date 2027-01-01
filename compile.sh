#!/usr/bin/env bash

if (return 0 2>/dev/null); then
  _codey_sourced=1
else
  _codey_sourced=0
fi

_codey_repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
_codey_bin_dir="${CODEY_BIN_DIR:-$HOME/.local/bin}"
_codey_show_help=0

_codey_args=("$@")
_codey_i=0
while [[ $_codey_i -lt ${#_codey_args[@]} ]]; do
  case "${_codey_args[$_codey_i]}" in
    --)
      break
      ;;
    -h|--help)
      _codey_show_help=1
      ;;
    --bin-dir)
      _codey_i=$((_codey_i + 1))
      if [[ $_codey_i -lt ${#_codey_args[@]} ]]; then
        _codey_bin_dir="${_codey_args[$_codey_i]}"
      fi
      ;;
    --bin-dir=*)
      _codey_bin_dir="${_codey_args[$_codey_i]#--bin-dir=}"
      ;;
  esac
  _codey_i=$((_codey_i + 1))
done
if [[ "$_codey_bin_dir" == "~/"* ]]; then
  _codey_bin_dir="$HOME/${_codey_bin_dir#~/}"
elif [[ "$_codey_bin_dir" == "~" ]]; then
  _codey_bin_dir="$HOME"
fi

(
  set -euo pipefail

  REPO_ROOT="$_codey_repo_root"
  WORKSPACE_DIR="$REPO_ROOT/codex-rs"
  SOURCED="$_codey_sourced"

  PROFILE="dev-small"
  TARGET_TRIPLE=""
  BIN_DIR="${CODEY_BIN_DIR:-$HOME/.local/bin}"
  LOCKED=0
  COLOR_MODE="auto"
  EXTRA_CARGO_ARGS=()

  print_usage() {
    cat <<'EOF'
Usage: compile.sh [options] [-- <extra cargo build args>]

Builds the `codey` binary from codex-rs and links it onto PATH.

Options:
  --release           Build with the release profile (target/release/codey)
  --dev               Build with the dev profile (target/debug/codey)
  --profile <name>    Build with a custom Cargo profile (default: dev-small)
  --target <triple>   Build for the specified Rust target
  --bin-dir <dir>     Directory for the `codey` symlink (default: $CODEY_BIN_DIR or ~/.local/bin)
  --locked            Pass --locked to cargo build
  --color             Force colored output
  --no-color          Disable colored output
  -h, --help          Show this help message and exit

Examples:
  ./compile.sh
  ./compile.sh --release
  ./compile.sh --dev --locked
  source ./compile.sh --bin-dir ~/.local/bin
  ./compile.sh -- --offline
EOF
  }

  while [[ $# -gt 0 ]]; do
    case "$1" in
      --release)
        PROFILE="release"
        shift
        ;;
      --dev)
        PROFILE="dev"
        shift
        ;;
      --profile)
        if [[ $# -lt 2 || -z "${2:-}" ]]; then
          echo "Error: --profile requires a profile name." >&2
          exit 1
        fi
        PROFILE="$2"
        shift 2
        ;;
      --profile=*)
        PROFILE="${1#--profile=}"
        if [[ -z "$PROFILE" ]]; then
          echo "Error: --profile requires a profile name." >&2
          exit 1
        fi
        shift
        ;;
      --target)
        if [[ $# -lt 2 || -z "${2:-}" ]]; then
          echo "Error: --target requires a target triple." >&2
          exit 1
        fi
        TARGET_TRIPLE="$2"
        shift 2
        ;;
      --bin-dir)
        if [[ $# -lt 2 || -z "${2:-}" ]]; then
          echo "Error: --bin-dir requires a directory path." >&2
          exit 1
        fi
        BIN_DIR="$2"
        shift 2
        ;;
      --bin-dir=*)
        BIN_DIR="${1#--bin-dir=}"
        if [[ -z "$BIN_DIR" ]]; then
          echo "Error: --bin-dir requires a directory path." >&2
          exit 1
        fi
        shift
        ;;
      --locked)
        LOCKED=1
        shift
        ;;
      --color)
        COLOR_MODE="always"
        shift
        ;;
      --no-color)
        COLOR_MODE="never"
        shift
        ;;
      -h|--help)
        print_usage
        exit 0
        ;;
      --)
        shift
        EXTRA_CARGO_ARGS=("$@")
        break
        ;;
      *)
        echo "Error: Unknown option: $1" >&2
        echo "Run './compile.sh --help' for usage." >&2
        exit 1
        ;;
    esac
  done

  if [[ "$BIN_DIR" == "~/"* ]]; then
    BIN_DIR="$HOME/${BIN_DIR#~/}"
  elif [[ "$BIN_DIR" == "~" ]]; then
    BIN_DIR="$HOME"
  fi

  # Configure ANSI colors.
  USE_COLOR=0
  case "$COLOR_MODE" in
    always)
      USE_COLOR=1
      ;;
    never)
      USE_COLOR=0
      ;;
    auto)
      if [[ -t 1 ]] && [[ -z "${NO_COLOR:-}" ]] && [[ "${TERM:-}" != "dumb" ]]; then
        USE_COLOR=1
      fi
      ;;
  esac

  if [[ "$USE_COLOR" -eq 1 ]]; then
    C_RESET=$'\033[0m'
    C_BOLD=$'\033[1m'
    C_DIM=$'\033[2m'
    C_CYAN=$'\033[36m'
    C_BLUE=$'\033[34m'
    C_GREEN=$'\033[32m'
    C_YELLOW=$'\033[33m'
    C_MAGENTA=$'\033[35m'
    C_RED=$'\033[31m'
  else
    C_RESET=""
    C_BOLD=""
    C_DIM=""
    C_CYAN=""
    C_BLUE=""
    C_GREEN=""
    C_YELLOW=""
    C_MAGENTA=""
    C_RED=""
  fi

  # Cargo maps the `dev` profile to target/debug rather than target/dev.
  if [[ "$PROFILE" == "dev" ]]; then
    TARGET_SUBDIR="debug"
  else
    TARGET_SUBDIR="$PROFILE"
  fi
  if [[ -n "$TARGET_TRIPLE" ]]; then
    TARGET_SUBDIR="$TARGET_TRIPLE/$TARGET_SUBDIR"
  fi

  BUILT_BIN="$WORKSPACE_DIR/target/$TARGET_SUBDIR/codey"
  LINK_PATH="$BIN_DIR/codey"
  TOTAL_STEPS=4
  TOTAL_START=$SECONDS

  format_duration() {
    local secs="$1"
    if [[ "$secs" -ge 60 ]]; then
      printf '%dm %02ds' "$((secs / 60))" "$((secs % 60))"
    else
      printf '%ds' "$secs"
    fi
  }

  progress_step() {
    local step="$1"
    local label="$2"
    local bar_width=16
    local pct=$((step * 100 / TOTAL_STEPS))
    local filled=$((step * bar_width / TOTAL_STEPS))
    local empty=$((bar_width - filled))
    local fill_str=""
    local empty_str=""
    local i

    for ((i = 0; i < filled; i++)); do fill_str+="█"; done
    for ((i = 0; i < empty; i++)); do empty_str+="░"; done

    local bar_color="$C_CYAN"
    if [[ "$step" -eq "$TOTAL_STEPS" ]]; then
      bar_color="$C_GREEN"
    elif [[ "$step" -eq 2 ]]; then
      bar_color="$C_BLUE"
    elif [[ "$step" -eq 3 ]]; then
      bar_color="$C_MAGENTA"
    fi

    printf '\n%s[%s%s%s%s%s]%s %s%3d%%%s  %s[%d/%d]%s %s%s%s\n' \
      "$C_DIM" "$bar_color" "$fill_str" "$C_DIM" "$empty_str" "$C_DIM" "$C_RESET" \
      "$C_BOLD" "$pct" "$C_RESET" \
      "$bar_color" "$step" "$TOTAL_STEPS" "$C_RESET" \
      "$C_BOLD" "$label" "$C_RESET"
  }

  info() {
    printf '  %s→%s %s\n' "$C_CYAN" "$C_RESET" "$1"
  }

  ok() {
    printf '  %s✓%s %s\n' "$C_GREEN" "$C_RESET" "$1"
  }

  warn() {
    printf '  %s!%s %s%s%s\n' "$C_YELLOW" "$C_RESET" "$C_YELLOW" "$1" "$C_RESET" >&2
  }

  fail() {
    printf '\n  %s✗ Error:%s %s\n' "$C_RED$C_BOLD" "$C_RESET" "$1" >&2
    exit 1
  }

  on_error() {
    local code=$?
    printf '\n%s────────────────────────────────────────────────────────────────%s\n' "$C_RED" "$C_RESET" >&2
    printf '  %s✗ codey build failed%s %s(exit %d after %s)%s\n' \
      "$C_RED$C_BOLD" "$C_RESET" "$C_DIM" "$code" "$(format_duration $((SECONDS - TOTAL_START)))" "$C_RESET" >&2
    printf '%s────────────────────────────────────────────────────────────────%s\n' "$C_RED" "$C_RESET" >&2
    exit "$code"
  }
  trap on_error ERR

  # Banner
  printf '\n%s╭──────────────────────────────────────────────────────────────╮%s\n' "$C_CYAN" "$C_RESET"
  printf '%s│%s  %sCodey Build & Link%s                                          %s│%s\n' "$C_CYAN" "$C_RESET" "$C_BOLD$C_MAGENTA" "$C_RESET" "$C_CYAN" "$C_RESET"
  printf '%s╰──────────────────────────────────────────────────────────────╯%s\n' "$C_CYAN" "$C_RESET"
  printf '  %sProfile:%s   %s%s%s\n' "$C_DIM" "$C_RESET" "$C_YELLOW$C_BOLD" "$PROFILE" "$C_RESET"
  printf '  %sWorkspace:%s %s\n' "$C_DIM" "$C_RESET" "$WORKSPACE_DIR"
  printf '  %sOutput:%s    %s\n' "$C_DIM" "$C_RESET" "$BUILT_BIN"
  printf '  %sPATH Link:%s %s\n' "$C_DIM" "$C_RESET" "$LINK_PATH"

  # ── Step 1/4: Checking toolchain ───────────────────────────────────────────
  progress_step 1 "Checking toolchain"

  if [[ ! -f "$WORKSPACE_DIR/Cargo.toml" ]]; then
    fail "Expected Cargo workspace at $WORKSPACE_DIR/Cargo.toml"
  fi

  if ! command -v cargo >/dev/null 2>&1; then
    if [[ -f "$HOME/.cargo/env" ]]; then
      info "cargo not found on PATH; sourcing $HOME/.cargo/env"
      # shellcheck disable=SC1091
      source "$HOME/.cargo/env"
    fi
  fi

  if ! command -v cargo >/dev/null 2>&1; then
    fail "cargo not found. Install Rust via https://rustup.rs and try again."
  fi
  if ! command -v rustc >/dev/null 2>&1; then
    fail "rustc not found. Install Rust via https://rustup.rs and try again."
  fi

  # Enter codex-rs so rust-toolchain.toml and .cargo/config.toml are respected.
  cd "$WORKSPACE_DIR"

  CARGO_VER="$(cargo --version)"
  RUSTC_VER="$(rustc --version)"
  ok "$CARGO_VER"
  ok "$RUSTC_VER"

  # ── Step 2/4: Building codey ───────────────────────────────────────────────
  progress_step 2 "Building codey ($PROFILE)"

  CARGO_ARGS=(build --manifest-path "$WORKSPACE_DIR/Cargo.toml" -p codex-cli --bin codey)
  if [[ "$PROFILE" == "release" ]]; then
    CARGO_ARGS+=(--release)
  elif [[ "$PROFILE" != "dev" ]]; then
    CARGO_ARGS+=(--profile "$PROFILE")
  fi
  if [[ "$LOCKED" -eq 1 ]]; then
    CARGO_ARGS+=(--locked)
  fi
  if [[ -n "$TARGET_TRIPLE" ]]; then
    CARGO_ARGS+=(--target "$TARGET_TRIPLE")
  fi
  if [[ ${#EXTRA_CARGO_ARGS[@]} -gt 0 ]]; then
    CARGO_ARGS+=("${EXTRA_CARGO_ARGS[@]}")
  fi

  info "Running: cargo ${CARGO_ARGS[*]}"

  if [[ "$USE_COLOR" -eq 1 ]]; then
    export CARGO_TERM_COLOR=always
  else
    export CARGO_TERM_COLOR=never
  fi
  export CARGO_TERM_PROGRESS_WHEN=auto

  BUILD_START=$SECONDS
  cargo "${CARGO_ARGS[@]}"
  BUILD_ELAPSED=$((SECONDS - BUILD_START))

  if [[ ! -x "$BUILT_BIN" ]]; then
    fail "Build succeeded, but expected binary is missing or not executable: $BUILT_BIN"
  fi

  BIN_SIZE="$(du -h "$BUILT_BIN" | awk '{print $1}')"
  ok "Built $BUILT_BIN ($BIN_SIZE) in $(format_duration "$BUILD_ELAPSED")"

  # ── Step 3/4: Linking binary into PATH ─────────────────────────────────────
  progress_step 3 "Linking binary into PATH"

  mkdir -p "$BIN_DIR"
  BIN_DIR_REAL="$(cd "$BIN_DIR" && pwd -P)"
  LINK_PATH="$BIN_DIR_REAL/codey"

  TMP_LINK="$BIN_DIR_REAL/.codey.tmp.$$"
  rm -f "$TMP_LINK"
  ln -s "$BUILT_BIN" "$TMP_LINK"

  if mv -Tf "$TMP_LINK" "$LINK_PATH" 2>/dev/null; then
    :
  else
    rm -f "$TMP_LINK"
    ln -sfn "$BUILT_BIN" "$LINK_PATH"
  fi

  ok "Linked $LINK_PATH -> $BUILT_BIN"

  # Ensure BIN_DIR is on PATH (and persist to shell rc if missing).
  PATH_UPDATED_RC=""
  PATH_MISSING=0
  case ":$PATH:" in
    *":$BIN_DIR:"*|*":$BIN_DIR_REAL:"*)
      ok "$BIN_DIR_REAL is already in PATH"
      ;;
    *)
      PATH_MISSING=1
      SHELL_NAME="$(basename "${SHELL:-sh}")"
      case "$SHELL_NAME" in
        zsh)  RC_FILE="$HOME/.zshrc" ;;
        bash) RC_FILE="$HOME/.bashrc" ;;
        *)    RC_FILE="$HOME/.profile" ;;
      esac

      EXPORT_LINE="export PATH=\"$BIN_DIR_REAL:\$PATH\""
      if [[ -f "$RC_FILE" ]] && grep -Fq "$BIN_DIR_REAL" "$RC_FILE"; then
        info "$BIN_DIR_REAL is already referenced in $RC_FILE (not active in current PATH)"
      else
        {
          printf '\n# Added by codey compile.sh\n'
          printf '%s\n' "$EXPORT_LINE"
        } >> "$RC_FILE"
        PATH_UPDATED_RC="$RC_FILE"
        ok "Added $BIN_DIR_REAL to $RC_FILE"
      fi

      if [[ "$SOURCED" -eq 1 ]]; then
        info "Exporting $BIN_DIR_REAL into current shell PATH"
      else
        warn "Reload your shell or run: export PATH=\"$BIN_DIR_REAL:\$PATH\""
      fi
      ;;
  esac

  # Check for another `codey` shadowing our symlink earlier in PATH.
  hash -r 2>/dev/null || true
  EFFECTIVE_PATH_CHECK="$PATH"
  if [[ "$PATH_MISSING" -eq 1 ]]; then
    EFFECTIVE_PATH_CHECK="$BIN_DIR_REAL:$PATH"
  fi
  SHADOW_CHECK="$(PATH="$EFFECTIVE_PATH_CHECK" command -v codey 2>/dev/null || true)"
  if [[ -n "$SHADOW_CHECK" && "$SHADOW_CHECK" != "$LINK_PATH" ]]; then
    warn "Another 'codey' appears earlier in PATH: $SHADOW_CHECK"
    warn "It shadows $LINK_PATH. Remove it or reorder PATH so $BIN_DIR_REAL comes first."
  fi

  # ── Step 4/4: Verifying installation ───────────────────────────────────────
  progress_step 4 "Verifying installation"

  RESOLVED_CMD="$(PATH="$EFFECTIVE_PATH_CHECK" command -v codey 2>/dev/null || true)"
  if readlink -f "$LINK_PATH" >/dev/null 2>&1; then
    RESOLVED_TARGET="$(readlink -f "$LINK_PATH")"
  else
    RESOLVED_TARGET="$BUILT_BIN"
  fi

  VERSION_OUT="$("$LINK_PATH" --version 2>&1 || true)"
  TOTAL_ELAPSED=$((SECONDS - TOTAL_START))

  printf '\n%s╭──────────────────────────────────────────────────────────────╮%s\n' "$C_GREEN" "$C_RESET"
  printf '%s│%s  %s✓ Codey is built and ready!%s                                 %s│%s\n' "$C_GREEN" "$C_RESET" "$C_GREEN$C_BOLD" "$C_RESET" "$C_GREEN" "$C_RESET"
  printf '%s╰──────────────────────────────────────────────────────────────╯%s\n' "$C_GREEN" "$C_RESET"
  printf '  %sVersion:%s    %s%s%s\n' "$C_DIM" "$C_RESET" "$C_BOLD" "${VERSION_OUT:-unknown}" "$C_RESET"
  printf '  %sCommand:%s    %s\n' "$C_DIM" "$C_RESET" "${RESOLVED_CMD:-$LINK_PATH}"
  printf '  %sSymlink:%s    %s -> %s\n' "$C_DIM" "$C_RESET" "$LINK_PATH" "$RESOLVED_TARGET"
  printf '  %sSize:%s       %s\n' "$C_DIM" "$C_RESET" "$BIN_SIZE"
  printf '  %sTotal time:%s %s\n' "$C_DIM" "$C_RESET" "$(format_duration "$TOTAL_ELAPSED")"
  if [[ -n "$PATH_UPDATED_RC" && "$SOURCED" -eq 0 ]]; then
    printf '\n  %sNote:%s Restart your shell or run %ssource %s%s\n' "$C_YELLOW" "$C_RESET" "$C_BOLD" "$PATH_UPDATED_RC" "$C_RESET"
  fi
  printf '\n'
)
_codey_rc=$?

# When sourced and successful (not --help), export BIN_DIR onto caller PATH if missing.
if [[ "$_codey_sourced" -eq 1 && "$_codey_rc" -eq 0 && "$_codey_show_help" -eq 0 ]]; then
  if [[ -d "$_codey_bin_dir" ]]; then
    _codey_bin_dir_real="$(cd "$_codey_bin_dir" && pwd -P)"
  else
    _codey_bin_dir_real="$_codey_bin_dir"
  fi
  case ":$PATH:" in
    *":$_codey_bin_dir:"*|*":$_codey_bin_dir_real:"*)
      ;;
    *)
      export PATH="$_codey_bin_dir_real:$PATH"
      ;;
  esac
  hash -r 2>/dev/null || true
fi

unset _codey_repo_root _codey_bin_dir _codey_bin_dir_real _codey_show_help _codey_args _codey_i

if [[ "$_codey_sourced" -eq 1 ]]; then
  unset _codey_sourced
  return "$_codey_rc"
else
  unset _codey_sourced
  exit "$_codey_rc"
fi
