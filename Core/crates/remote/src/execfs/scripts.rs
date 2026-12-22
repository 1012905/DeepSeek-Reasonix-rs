//! The fixed POSIX scripts. Their bodies are the wire: byte-identical to the
//! reference, so a far-side `/bin/sh` answers the same way it does today.

/// The scripts' own statuses. Anything else non-zero is a failure whose text
/// belongs to the tool and is kept for the log, never matched.
// Go: execfs.go:49-55.
pub(super) const EXIT_MISSING: i32 = 44;
pub(super) const EXIT_IS_DIR: i32 = 45;
pub(super) const EXIT_TOOL_MISSING: i32 = 46;
pub(super) const EXIT_TOO_LARGE: i32 = 47;
pub(super) const EXIT_DENIED: i32 = 48;

/// Prefixes a script with a check that every program it execs exists, so a
/// stripped-down userland answers with the tool's name instead of a shell's
/// "not found" buried in stderr.
// Go: execfs.go:60.
pub(super) fn needs(tools: &str, body: &str) -> String {
    format!(
        r##"for t in {tools}; do command -v "$t" >/dev/null 2>&1 || {{ printf %s "$t"; exit 46; }}; done
{body}"##
    )
}

// Go: execfs.go:66 statScript.
pub(super) fn stat_script() -> String {
    needs(
        "stat",
        r##"[ -e "$1" ] || exit 44
exec stat -L -c '%s %f %Y' -- "$1""##,
    )
}

// Go: execfs.go:69 readScript.
pub(super) fn read_script() -> String {
    needs(
        "head",
        r##"[ -e "$1" ] || exit 44
[ -d "$1" ] && exit 45
exec head -c "$2" -- "$1""##,
    )
}

// Go: execfs.go:73 downloadScript.
pub(super) fn download_script() -> String {
    needs(
        "stat head",
        r##"[ -e "$1" ] || exit 44
[ -d "$1" ] && exit 45
[ "$(stat -L -c %s -- "$1")" -le "$2" ] || exit 47
exec head -c "$2" -- "$1""##,
    )
}

// Go: execfs.go:78 writeScript.
pub(super) fn write_script() -> String {
    needs(
        "cat chmod mv rm wc dirname basename",
        r##"t="$(dirname -- "$1")/.$(basename -- "$1").reasonix-tmp-$4"
umask 077
set -C
exec 3> "$t" || exit 1
set +C
{ cat >&3 && exec 3>&- && chmod "$2" "$t" && [ "$(wc -c < "$t")" -eq "$3" ] && mv -f -- "$t" "$1"; } || { rm -f -- "$t"; exit 1; }"##,
    )
}

// Go: execfs.go:85 mkdirAllScript.
pub(super) fn mkdir_all_script() -> String {
    needs("mkdir", r##"exec mkdir -p -- "$1""##)
}

// Go: execfs.go:86 mkdirScript.
pub(super) fn mkdir_script() -> String {
    needs("mkdir", r##"exec mkdir -- "$1""##)
}

// Go: execfs.go:87 chmodScript.
pub(super) fn chmod_script() -> String {
    needs(
        "chmod",
        r##"[ -e "$1" ] || exit 44
exec chmod "$2" -- "$1""##,
    )
}

// Go: execfs.go:90 removeScript.
pub(super) fn remove_script() -> String {
    needs(
        "rm rmdir",
        r##"[ -e "$1" ] || [ -L "$1" ] || exit 44
if [ -d "$1" ] && [ ! -L "$1" ]; then
  if [ "$2" = 1 ]; then exec rm -rf -- "$1"; else exec rmdir -- "$1"; fi
fi
exec rm -f -- "$1""##,
    )
}

// Go: execfs.go:96 realPathScript.
pub(super) fn real_path_script() -> String {
    needs(
        "readlink",
        r##"case "$1" in
"~") p=$HOME ;;
"~/"*) p=$HOME/${1#"~/"} ;;
*) p=$1 ;;
esac
exec readlink -f -- "$p""##,
    )
}

/// Each entry is a kind byte (d: directory, symlinks to one included; f:
/// anything else) and the name, closed by a NUL so no name can end it early.
/// Not `needs`-wrapped: it execs nothing but the shell's own builtins.
// Go: execfs.go:105 listScript.
pub(super) fn list_script() -> String {
    r##"[ -d "$1" ] || { [ -e "$1" ] && exit 45; exit 44; }
[ -r "$1" ] && [ -x "$1" ] || exit 48
cd -- "$1" || exit 1
for f in ./* ./.[!.]* ./..?*; do
  [ -e "$f" ] || [ -L "$f" ] || continue
  if [ -d "$f" ]; then printf 'd%s\0' "${f#./}"; else printf 'f%s\0' "${f#./}"; fi
done
exit 0"##
        .to_string()
}
