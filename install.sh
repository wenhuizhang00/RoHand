#!/bin/sh
# Install RoHand with cargo; Rust is installed with rustup first when it is missing.
#
#   curl -LsSf https://raw.githubusercontent.com/wenhuizhang00/RoHand/main/install.sh | sh
#
# RoHand is built from its source on GitHub. ROHAND_INSTALL_SPEC picks something else to build: a local checkout (a
# directory) or another git URL. CARGO_INSTALL_ROOT picks where the binary goes. Run it again, or `rohand update`, to
# upgrade. Building needs a C compiler (Xcode Command Line Tools on macOS, build-essential on Debian or Ubuntu).
set -eu

spec="${ROHAND_INSTALL_SPEC:-https://github.com/wenhuizhang00/RoHand}"
caller_path="$PATH"     # the PATH of the shell that ran this, which is where `rohand` is typed next
cargo_home="${CARGO_HOME:-$HOME/.cargo}"

if ! command -v cargo >/dev/null 2>&1; then
    if [ ! -x "$cargo_home/bin/cargo" ]; then
        echo "Installing Rust (https://rustup.rs), which builds RoHand..."
        if command -v curl >/dev/null 2>&1; then
            curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
        elif command -v wget >/dev/null 2>&1; then
            wget -qO- https://sh.rustup.rs | sh -s -- -y --profile minimal
        else
            echo "error: neither curl nor wget is available to download rustup" >&2
            exit 1
        fi
    fi
    PATH="$cargo_home/bin:$PATH"
    export PATH
fi

# RoHand needs Rust 1.89 or later; an older toolchain installed with rustup is brought up to date first.
version="$(rustc --version 2>/dev/null | awk '{print $2}')"
minor="$(echo "$version" | cut -d. -f2)"
if [ -n "$minor" ] && [ "$minor" -lt 89 ] 2>/dev/null; then
    if command -v rustup >/dev/null 2>&1; then
        echo "Updating Rust $version to the latest stable (RoHand needs 1.89 or later)..."
        rustup update stable
    else
        echo "error: RoHand needs Rust 1.89 or later; this is $version" >&2
        exit 1
    fi
fi

if [ -d "$spec" ]; then
    cargo install --locked --force --path "$spec"
else
    cargo install --locked --force --git "$spec"
fi

bin_dir="${CARGO_INSTALL_ROOT:-$cargo_home}/bin"
echo
echo "RoHand is installed in $bin_dir. Next:"
case ":$caller_path:" in
    *":$bin_dir:"*) ;;
    *)
        if [ -f "$cargo_home/env" ] && [ -z "${CARGO_INSTALL_ROOT:-}" ]; then
            echo "  . \"$cargo_home/env\"     # or open a new terminal: $bin_dir is not on this shell's PATH yet"
        else
            echo "  export PATH=\"$bin_dir:\$PATH\"     # $bin_dir is not on this shell's PATH yet"
        fi ;;
esac
echo "  rohand login              # an API key: openai | anthropic | openrouter | gemini | deepseek | ..."
echo "  rohand studio install     # optional: the companion plugin for Roblox Studio"
echo "  cd your/project && rohand"
