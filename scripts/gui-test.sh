#!/usr/bin/env bash
# Drives the real Mergewell window on a virtual X display and checks the
# Changes tab's hunk and line staging end to end: real clicks and key
# presses, results checked through git, a screenshot saved for every step.
#
#   scripts/gui-test.sh            # build, run, print PASS/FAIL per check
#   KEEP=1 scripts/gui-test.sh     # also keep the scratch repos
#   OUT=/some/dir scripts/gui-test.sh
#
# Needs: Xvfb, xdotool, scrot (sudo apt install xvfb xdotool scrot),
# python3, git, cargo. Your own Mergewell settings and accounts are never
# touched: the app runs with a scratch config directory.
#
# Buttons and lines are found on screen by colour (hunk headers, added and
# removed lines, filled buttons), so this assumes the default Dark theme,
# which a fresh config gets on a display with no desktop theme.

set -uo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT=${OUT:-$(mktemp -d "${TMPDIR:-/tmp}/mergewell-gui.XXXXXX")}
DISPLAY_NUM=${GUI_DISPLAY:-:97}
mkdir -p "$OUT/shots"

for tool in Xvfb xdotool scrot python3 git cargo; do
  command -v "$tool" >/dev/null || { echo "missing: $tool (sudo apt install xvfb xdotool scrot)"; exit 2; }
done

echo "Building…"
cargo build --quiet -p mergewell-app --manifest-path "$ROOT/Cargo.toml" || exit 2
BIN="$ROOT/target/debug/mergewell"

# ---------------------------------------------------------------- display --

Xvfb "$DISPLAY_NUM" -screen 0 1280x800x24 -nolisten tcp >"$OUT/xvfb.log" 2>&1 &
XVFB_PID=$!
APP_PID=""
export DISPLAY="$DISPLAY_NUM"

cleanup() {
  [ -n "$APP_PID" ] && kill "$APP_PID" 2>/dev/null
  kill "$XVFB_PID" 2>/dev/null
  [ "${KEEP:-0}" = 1 ] || rm -rf "$OUT/repos" "$OUT/config"
}
trap cleanup EXIT
sleep 1

# ---------------------------------------------------------------- helpers --

PASS=0
FAIL=0
SHOT=0

check() { # check "description" command...
  local what=$1
  shift
  if "$@" >/dev/null 2>&1; then
    PASS=$((PASS + 1))
    printf '  PASS  %s\n' "$what"
  else
    FAIL=$((FAIL + 1))
    printf '  FAIL  %s\n' "$what"
  fi
}

shot() { # shot name: saves the screen as NN-name.png
  SHOT=$((SHOT + 1))
  scrot -o "$OUT/shots/$(printf '%02d' "$SHOT")-$1.png"
}

wait_until() { # wait_until seconds command...: polls until it succeeds
  local deadline=$((SECONDS + $1))
  shift
  until "$@" >/dev/null 2>&1; do
    [ "$SECONDS" -ge "$deadline" ] && return 1
    sleep 0.2
  done
  sleep 0.5 # let the window redraw before the next look
}

launch() { # launch repo: starts the app on it and waits for its window
  [ -n "$APP_PID" ] && kill "$APP_PID" 2>/dev/null && sleep 0.5
  rm -rf "$OUT/config" && mkdir -p "$OUT/config"
  env -u WAYLAND_DISPLAY XDG_CONFIG_HOME="$OUT/config" ICED_BACKEND=tiny-skia \
    "$BIN" "$1" >>"$OUT/app.log" 2>&1 &
  APP_PID=$!
  wait_until 20 xdotool search --name Mergewell
  sleep 1.5
  # No window manager on Xvfb, so nothing gives the window keyboard focus.
  xdotool windowfocus --sync "$(xdotool search --name Mergewell | tail -1)"
}

click() { xdotool mousemove "$1" "$2" click 1; }
shift_click() { xdotool mousemove "$1" "$2" keydown shift click 1 keyup shift; }
key() { xdotool key "$@"; }
# Click somewhere empty so no text box has keyboard focus.
unfocus() { click 185 400; sleep 0.3; }

# Finds things on screen by colour (see probe.py below).
probe() { python3 "$OUT/probe.py" "$@"; }

# git helpers, run in the current scenario's repo ($R).
staged_clean() { git -C "$R" diff --cached --quiet; }
index_has() { git -C "$R" show ":$1" 2>/dev/null | grep -qxF -- "$2"; }
index_is() { [ "$(git -C "$R" show ":$1" 2>/dev/null)" = "$2" ]; }
file_has() { grep -qxF -- "$2" "$R/$1"; }
stashes() { git -C "$R" stash list | wc -l; }
stash_count_is() { [ "$(stashes)" -eq "$1" ]; }
not_in_index() { ! git -C "$R" ls-files --error-unmatch -- "$1"; }
is_untracked() { [ "$(git -C "$R" status --porcelain -- "$1")" = "?? $1" ]; }
headers_are() { [ "$(probe headers | wc -l)" -eq "$1" ]; }

# Header n's buttons, right to left: 1 = rightmost (Discard / Unstage).
header_button() { # header_button header button: prints "x y"
  probe buttons "$1" | sed -n "${2}p"
}
click_header_button() {
  local xy
  xy=$(header_button "$1" "$2") || return 1
  [ -n "$xy" ] || return 1
  # shellcheck disable=SC2086
  click $xy
}
click_line() { # click_line added|removed n [shift]
  local y
  y=$(probe lines "$1" | sed -n "${2}p")
  [ -n "$y" ] || return 1
  if [ "${3:-}" = shift ]; then shift_click 700 "$y"; else click 700 "$y"; fi
}
# A picked line turns highlight-blue, so for several clicks on the same
# hunk, read the row positions once, before the first click.
line_ys() { probe lines "$1"; }

new_repo() { # new_repo name: an empty repo with a test identity, in $R
  R="$OUT/repos/$1"
  rm -rf "$R" && mkdir -p "$R"
  git -C "$R" init -q -b main
  git -C "$R" config user.name Test
  git -C "$R" config user.email test@example.com
  git -C "$R" config commit.gpgsign false
}
commit_all() { git -C "$R" add -A && git -C "$R" commit -qm base; }

cat >"$OUT/probe.py" <<'PY'
"""Finds Mergewell's diff elements on a screenshot by colour.

  probe.py headers           y of each hunk header row
  probe.py lines added|removed   y of each added / removed line row
  probe.py buttons N         "x y" of header N's buttons, right to left
  probe.py undo              "x y" of the status bar's Undo button
  probe.py contrast X0 Y0 X1 Y1   best text contrast in that box (WCAG ratio)
"""
import subprocess, sys, os

shot = os.path.join(os.path.dirname(os.path.abspath(__file__)), "probe.ppm")
subprocess.run(["scrot", "-o", shot], check=True)
data = open(shot, "rb").read()
fields, i = [], 0
while len(fields) < 3:
    j = data.index(b"\n", i)
    line, i = data[i:j], j + 1
    if not line.startswith(b"#"):
        fields.append(line)
W, H = map(int, fields[1].split())
px = data[i:]

def at(x, y):
    k = (y * W + x) * 3
    return px[k], px[k + 1], px[k + 2]

def near(c, ref, tol=8):
    return all(abs(a - b) <= tol for a, b in zip(c, ref))

HEADER, ADDED, REMOVED = (49, 57, 76), (44, 71, 58), (77, 50, 54)
X_EDGE = 981  # inside the diff pane's right edge: row colour, no text
TOP, BOTTOM = 95, 688  # diff pane, below the tab strip, above the status bar

ROW = 19  # height of one diff line

def runs(kind, split=False):
    """Centres of the rows in `kind`'s colour. With `split`, a run of
    touching rows (several added lines in a row) gives one centre per line."""
    out, start = [], None
    for y in range(TOP, BOTTOM + 1):
        hit = y < BOTTOM and near(at(X_EDGE, y), kind)
        if hit and start is None:
            start = y
        elif not hit and start is not None:
            height = y - start
            if height >= 8:
                count = max(1, round(height / ROW)) if split else 1
                out += [start + (2 * k + 1) * height // (2 * count) for k in range(count)]
            start = None
    return out

cmd = sys.argv[1]
if cmd == "headers":
    for y in runs(HEADER):
        print(y)
elif cmd == "lines":
    for y in runs(ADDED if sys.argv[2] == "added" else REMOVED, split=True):
        print(y)
elif cmd == "buttons":
    y = runs(HEADER)[int(sys.argv[2]) - 1]
    found, x, end = [], 979, None
    while x > 380:
        filled = not near(at(x, y), HEADER, 14)
        if filled and end is None:
            end = x
        elif not filled and end is not None:
            if end - x >= 30:
                found.append(f"{(end + x) // 2} {y}")
            end = None
        x -= 1
    print("\n".join(found))
elif cmd == "contrast":
    # The box's most common colour is its background; the text is the pixel
    # that stands out most from it.
    from collections import Counter
    x0, y0, x1, y1 = map(int, sys.argv[2:6])
    box = [at(x, y) for y in range(y0, y1) for x in range(x0, x1)]
    bg = Counter(box).most_common(1)[0][0]
    def lum(c):
        def ch(v):
            v /= 255
            return v / 12.92 if v <= 0.03928 else ((v + 0.055) / 1.055) ** 2.4
        r, g, b = c
        return 0.2126 * ch(r) + 0.7152 * ch(g) + 0.0722 * ch(b)
    def ratio(a, b):
        la, lb = lum(a), lum(b)
        return (max(la, lb) + 0.05) / (min(la, lb) + 0.05)
    print(f"{max(ratio(c, bg) for c in box):.2f}")
elif cmd == "undo":
    # The status bar's only filled (grey) button; its label splits the
    # grey into pieces, so allow gaps.
    y, BUTTON = 705, (136, 138, 144)  # status bar row of the 720px window
    xs = [x for x in range(0, 940) if near(at(x, y), BUTTON, 10)]
    if xs:
        first, last = xs[0], xs[0]
        for x in xs[1:]:
            if x - last > 25:
                break
            last = x
        if last - first >= 30:
            print(f"{(first + last) // 2} {y}")
PY

# --------------------------------------------------------------- scenarios --

echo
echo "1. Hunks of a modified file"
new_repo three-hunks
seq -f "line %g" 30 >"$R/f.txt"
commit_all
sed -i 's/^line 2$/line 2 edited/; s/^line 15$/line 15 edited/; s/^line 28$/line 28 edited/' "$R/f.txt"
cp "$R/f.txt" "$OUT/f.txt.edited"
launch "$R"
shot initial
check "three hunks, each with its own header" headers_are 3

click_header_button 1 2 # Stage hunk
wait_until 10 index_has f.txt "line 2 edited"
shot staged-first-hunk
check "Stage hunk staged only the first hunk" \
  bash -c "git -C '$R' show :f.txt | grep -qx 'line 2 edited' && ! git -C '$R' show :f.txt | grep -q 'line 15 edited'"
check "Staged and Not staged sections both show (1 + 2 hunks)" headers_are 3
# Text that used to vanish into its background (now ≥ 4.5:1 by design;
# anti-aliased glyphs measure a bit lower, so ask for 3:1 on screen).
readable() { awk -v r="$(probe contrast "$@")" 'BEGIN { exit !(r >= 3.0) }'; }
echo "        status bar message contrast: $(probe contrast 12 697 330 714):1"
check "the status bar message is readable" readable 12 697 330 714
echo "        'partly' on the selected row: $(probe contrast 300 146 355 164):1"
check "the 'partly' badge is readable on the selected row" readable 300 146 355 164

click_header_button 1 1 # Unstage hunk
wait_until 10 staged_clean
shot unstaged-again
check "Unstage hunk took it back out" staged_clean

unfocus
key bracketright bracketright s
wait_until 10 index_has f.txt "line 28 edited"
shot keys-staged-third
check "] ] then S staged the third hunk only" \
  bash -c "! git -C '$R' show :f.txt | grep -q 'line 2 edited'"
key u
wait_until 10 staged_clean
check "U unstaged it again" staged_clean

click_header_button 2 1 # Discard hunk (the middle one)
wait_until 10 file_has f.txt "line 15"
shot discarded-middle
check "Discard hunk restored line 15 and kept the others" \
  bash -c "grep -qx 'line 2 edited' '$R/f.txt' && grep -qx 'line 15' '$R/f.txt'"
check "the discard left a backup" stash_count_is 1

xy=$(probe undo)
check "the status bar offers Undo" test -n "$xy"
# shellcheck disable=SC2086
[ -n "$xy" ] && click $xy
wait_until 10 cmp -s "$R/f.txt" "$OUT/f.txt.edited"
shot undo
check "Undo put the file back byte for byte" cmp -s "$R/f.txt" "$OUT/f.txt.edited"
check "Undo used up the backup" stash_count_is 0

click_header_button 1 1 # discard the first hunk again…
wait_until 10 stash_count_is 1
echo "edited later" >>"$R/f.txt" # …then edit the file outside the app
sleep 2
xy=$(probe undo)
# shellcheck disable=SC2086
[ -n "$xy" ] && click $xy
sleep 2
shot undo-refused
check "Undo after a later edit leaves the file alone" file_has f.txt "edited later"
check "…and keeps the backup" stash_count_is 1

echo
echo "2. Picking lines"
new_repo lines
seq -f "line %g" 10 >"$R/f.txt"
commit_all
sed -i 's/^line 5$/line 5\nA\nB\nC\nD\nE/' "$R/f.txt"
launch "$R"
ys=$(line_ys added)
click 700 "$(echo "$ys" | sed -n 2p)"       # B
shift_click 700 "$(echo "$ys" | sed -n 4p)" # Shift+click D: B, C, D
sleep 0.5
shot picked-three-lines
click_header_button 1 2 # "Stage 3 lines"
wait_until 10 index_has f.txt B
shot staged-picked-lines
check "exactly B, C and D were staged" \
  index_is f.txt "$(printf 'line %s\n' 1 2 3 4 5; printf 'B\nC\nD\n'; printf 'line %s\n' 6 7 8 9 10)"

echo
echo "3. Binary, deleted and new files"
new_repo files
printf '\0\1\2' >"$R/b.bin"
printf 'a\nb\n' >"$R/gone.txt"
commit_all
printf '\0\9\9' >"$R/b.bin"
rm "$R/gone.txt"
printf 'one\ntwo\nthree\n' >"$R/new.txt"
launch "$R"
shot binary
check "a binary file shows no hunk controls" headers_are 0
echo "        'deleted' label: $(probe contrast 40 171 100 188):1, 'new' label: $(probe contrast 40 195 100 212):1"
check "the 'deleted' and 'new' labels are readable" \
  bash -c "$(declare -f readable probe); OUT='$OUT'; readable 40 171 100 188 && readable 40 195 100 212"

unfocus
key Down
wait_until 5 headers_are 1
click_line removed 1 # can't be picked in a deleted file…
click_header_button 1 2 # …so this stages the whole deletion
wait_until 10 not_in_index gone.txt
shot deleted-staged
check "a deleted file stages as a whole (line clicks ignored)" not_in_index gone.txt

unfocus
key Down
wait_until 5 headers_are 1
click_line added 2 # "two"
click_header_button 1 2 # Stage 1 line
wait_until 10 index_is new.txt two
shot new-file-line
check "one line of an untracked file staged" index_is new.txt two
click_header_button 1 1 # Unstage hunk (the Staged section comes first)
wait_until 10 is_untracked new.txt
check "unstaging all of it makes it untracked again" is_untracked new.txt

echo
echo "4. Keys stay in the Summary box"
click 185 511 # the Summary box
key s bracketright u
sleep 1
shot typed-in-summary
check "typing s ] u in Summary staged nothing" is_untracked new.txt

echo
echo "5. Pulling when both sides moved, and conflicts"
# These screens have rows of identical grey buttons, so this scenario clicks
# fixed positions. They match the files below in the 1000x720 window; if the
# layout changes, update them (the screenshots show where things moved).
diverged_pair() { # diverged_pair name: an "up" repo and a clone "me", in $UP / $R
  UP="$OUT/repos/$1-up"
  R="$OUT/repos/$1"
  rm -rf "$UP" "$R" && mkdir -p "$UP"
  git -C "$UP" init -q -b main
  git -C "$UP" config user.name Test && git -C "$UP" config user.email test@example.com
  git -C "$UP" config commit.gpgsign false
}
clone_me() {
  git clone -q "$UP" "$R"
  git -C "$R" config user.name Test && git -C "$R" config user.email test@example.com
  git -C "$R" config commit.gpgsign false
}
in_operation() { [ -e "$R/.git/MERGE_HEAD" ] || [ -d "$R/.git/rebase-merge" ]; }
no_operation() { ! in_operation; }

diverged_pair merge
printf 'fn main() {\n    let greeting = "hello";\n    println!("{greeting}");\n}\n' >"$UP/main.rs"
printf 'one\ntwo\nthree\n' >"$UP/notes.txt"
git -C "$UP" add . && git -C "$UP" commit -qm base
clone_me
sed -i 's/"hello"/"hi there"/' "$R/main.rs" && git -C "$R" commit -qam "Friendlier greeting"
sed -i 's/"hello"/"good morning"/' "$UP/main.rs" && sed -i 's/two/TWO/' "$UP/notes.txt"
git -C "$UP" commit -qam "Morning greeting"
git -C "$R" fetch -q
launch "$R"
click 740 24 # Pull ↓1
sleep 1
shot pull-asks
click 805 127 # Merge
wait_until 10 in_operation
shot merge-conflict
check "Merge stopped at the conflict in main.rs" bash -c "git -C '$R' status --porcelain | grep -q '^UU main.rs'"
click 413 376 # Use yours
sleep 0.5
click 495 664 # Save resolution
wait_until 10 bash -c "! git -C '$R' ls-files -u | grep -q ."
check "Use yours + Save resolved it" bash -c "grep -q 'hi there' '$R/main.rs' && ! git -C '$R' ls-files -u | grep -q ."
click 810 127 # Continue merge
wait_until 10 no_operation
shot merge-finished
check "Continue merge made the merge commit" bash -c "[ \$(git -C '$R' log -1 --format=%P | wc -w) -eq 2 ]"
check "…keeping yours and the incoming notes.txt" bash -c "grep -q 'hi there' '$R/main.rs' && grep -qx TWO '$R/notes.txt'"

diverged_pair rebase
printf 'colour = "red"\nsize = 1\n' >"$UP/config.toml"
printf 'v1\n' >"$UP/VERSION"
git -C "$UP" add . && git -C "$UP" commit -qm base
clone_me
sed -i 's/red/green/' "$R/config.toml" && git -C "$R" commit -qam "Use green"
echo v2-mine >"$R/VERSION" && git -C "$R" commit -qam "Bump to v2"
sed -i 's/red/blue/' "$UP/config.toml" && echo v2 >"$UP/VERSION" && git -C "$UP" commit -qam "Blue and v2"
git -C "$R" fetch -q
launch "$R"
click 740 24 # Pull ↓1
sleep 1
click 875 127 # Rebase
wait_until 10 in_operation
shot rebase-first-stop
check "Rebase stopped at commit 1 of 2" bash -c "[ \$(cat '$R/.git/rebase-merge/msgnum') = 1 ]"
click 413 341 # Use yours (your commit: green)
sleep 0.5
click 495 664 # Save resolution
wait_until 10 bash -c "! git -C '$R' ls-files -u | grep -q ."
click 679 127 # Continue rebase
wait_until 10 bash -c "[ \$(cat '$R/.git/rebase-merge/msgnum' 2>/dev/null) = 2 ]"
shot rebase-second-stop
check "…then stopped at commit 2 of 2" bash -c "[ \$(cat '$R/.git/rebase-merge/msgnum') = 2 ]"
click 643 203 # Use incoming for the whole file
wait_until 10 bash -c "! git -C '$R' ls-files -u | grep -q ."
click 679 127 # Continue rebase
wait_until 10 no_operation
shot rebase-finished
check "Rebase finished, linear, with yours on top" \
  bash -c "[ \$(git -C '$R' log -1 --format=%P | wc -w) -eq 1 ] && [ \"\$(git -C '$R' log -1 --format=%s)\" = 'Use green' ]"
check "…green kept (yours), v2 taken (incoming)" bash -c "grep -q green '$R/config.toml' && grep -qx v2 '$R/VERSION'"

# ----------------------------------------------------------------- report --

echo
echo "$PASS passed, $FAIL failed. Screenshots: $OUT/shots"
[ "$FAIL" -eq 0 ]
