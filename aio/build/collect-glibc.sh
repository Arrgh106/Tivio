#!/bin/sh
# Build helper (aio/Dockerfile): copies the glibc loader and the system
# libraries that the given programs link against into OUT, so that the
# unchanged upstream binaries run on the Alpine/musl base of supabase/postgres.
# They are started as OUT/ld.so --library-path OUT[:...] PROGRAM.
#
# Usage: collect-glibc.sh [--optional] [--root DIR] OUT FILE_OR_DIR...
#   --optional   a root without a glibc loader (static programs) is fine:
#                nothing is collected and OUT is not created
#   --root DIR   the programs live in DIR (a copied image without a shell);
#                the loader runs there through chroot
#   FILE_OR_DIR  an ELF program or library, or a directory whose *.so*
#                files are inspected as well
# Only libraries from the system directories (/lib*, /usr/lib*) are copied;
# libraries that ship with the program (e.g. /opt/imgproxy/lib) stay where
# the program keeps them.
set -eu

optional=0
if [ "${1:-}" = "--optional" ]; then
    optional=1
    shift
fi
root=""
if [ "${1:-}" = "--root" ]; then
    root=$2
    shift 2
fi
out=$1
shift

# resolve PATH: PATH inside the root with its symlinks followed there
# (absolute links point into the root, not into this file system).
resolve() {
    resolved=$1
    while [ -L "$root$resolved" ]; do
        link=$(readlink "$root$resolved")
        case "$link" in
            /*) resolved=$link ;;
            *) resolved=$(dirname "$resolved")/$link ;;
        esac
    done
    printf '%s\n' "$resolved"
}

loader=""
for candidate in /lib64/ld-linux-x86-64.so.2 /lib/ld-linux-aarch64.so.1; do
    if [ -e "$root$(resolve "$candidate")" ]; then
        loader=$candidate
        break
    fi
done
if [ -z "$loader" ]; then
    if [ "$optional" -eq 1 ]; then
        echo "collect-glibc: no glibc loader in ${root:-/}; static programs, nothing to collect"
        exit 0
    fi
    echo "collect-glibc: no glibc loader in ${root:-/}" >&2
    exit 1
fi

list_libraries() {
    if [ -n "$root" ]; then
        chroot "$root" "$loader" --list "$1"
    else
        "$loader" --list "$1"
    fi
}

mkdir -p "$out"
work=$(mktemp -d)
for target do
    if [ -d "$root$target" ]; then
        (cd "$root$target" && find . -type f -name '*.so*') | sed "s|^\.|$target|"
    else
        printf '%s\n' "$target"
    fi
done > "$work/files"

while IFS= read -r file; do
    list_libraries "$file" 2>/dev/null || true
done < "$work/files" |
    sed -n 's/^.* => \(\/[^ ]*\) (0x[0-9a-f]*)$/\1/p' |
    sort -u > "$work/libraries"

while IFS= read -r library; do
    case "$library" in
        /lib/*|/lib64/*|/usr/lib/*|/usr/lib64/*) cp "$root$(resolve "$library")" "$out/$(basename "$library")" ;;
    esac
done < "$work/libraries"
cp "$root$(resolve "$loader")" "$out/ld.so"

[ -s "$work/libraries" ] || { echo "collect-glibc: no libraries found" >&2; exit 1; }
grep -q 'libc\.so\.6$' "$work/libraries" || { echo "collect-glibc: libc.so.6 not found" >&2; exit 1; }
rm -rf "$work"
ls "$out"
