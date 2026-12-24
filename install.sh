#!/bin/sh
# Puts the newest sehatop in ~/.local/bin. No root, nothing else is changed.
set -eu

fail() {
    echo "sehatop was not installed: $1" >&2
    exit 1
}

download() {
    if command -v curl >/dev/null; then
        curl -fsSL -o "$2" "$1"
    elif command -v wget >/dev/null; then
        wget -qO "$2" "$1"
    else
        fail "curl or wget is needed"
    fi
}

# In a function, so that a download that stops halfway runs nothing.
main() {
    from=https://github.com/ilhamdean/sehatop/releases/latest/download
    folder=$HOME/.local/bin

    [ "$(uname -sm)" = "Linux x86_64" ] || fail "it needs Linux on x86_64, this is $(uname -sm)"

    mkdir -p "$folder"
    # In the same folder, so that the last step replaces an older version at once.
    new=$(mktemp -d "$folder/.sehatop.XXXXXX")
    trap 'rm -rf "$new"' EXIT
    trap 'exit 1' HUP INT TERM

    echo "Downloading sehatop"
    download "$from/sehatop" "$new/sehatop" || fail "the download did not work"
    download "$from/sehatop.sha256" "$new/sehatop.sha256" || fail "the download did not work"
    (cd "$new" && sha256sum -c sehatop.sha256 >/dev/null 2>&1) || fail "the checksum is wrong, please try again"
    chmod +x "$new/sehatop"
    version=$("$new/sehatop" --version) || fail "it does not run on this computer"
    mv -f "$new/sehatop" "$folder/sehatop"

    echo "$version is installed in $folder"
    case ":$PATH:" in
    *":$folder:"*) echo "Start it with: sehatop" ;;
    *)
        echo "Start it with: $folder/sehatop"
        echo "To start it with just \"sehatop\", add $folder to your PATH. On many systems it is there after you sign in again."
        ;;
    esac
}

main
