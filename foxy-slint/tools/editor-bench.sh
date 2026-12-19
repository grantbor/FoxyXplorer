#!/usr/bin/env bash
# D6.9b: reuse the existing release harnesses without changing their workloads.
# Linux helper. GUI mode is for the generated synthetic fixtures ONLY.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
slint="$root/target/release/foxyxplorer"
iced="$root/target/release/foxyxplorer-iced"
hit="$root/target/release/examples/hit_bench"

fail() { echo "$*" >&2; exit 1; }
usage() { fail "Usage: $0 [headless | gui REPORT_DIRECTORY [30000|100000|1000000] [both|slint|iced]]"; }
need_bin() { [[ -x "$1" ]] || fail "Missing executable: $1 (build the release targets first; see docs/slint-d6-final-audit.md)"; }
metadata() {
    uname -smr
    if [[ -r /proc/cpuinfo ]]; then grep -m1 '^model name' /proc/cpuinfo || true; fi
    if command -v rustc >/dev/null; then rustc --version; fi
    echo "TZ=${TZ:-system} LANG=${LANG:-unset}"
    git -C "$root" rev-parse --short HEAD 2>/dev/null || true
    if [[ -n $(git -C "$root" status --porcelain --untracked-files=no 2>/dev/null || true) ]]; then
        echo "tracked_worktree=modified"
    else
        echo "tracked_worktree=clean_or_unavailable"
    fi
}
verify_fixture() {
    (cd "$run" && sha256sum --check --status fixtures.sha256) || fail "Original synthetic fixture changed or is missing; do not compare this run."
}
[[ $(uname -s) == Linux ]] || fail 'This combined helper requires Linux; use the individual existing harnesses on other platforms.'
case ${1:-headless} in
    headless)
        [[ $# -le 1 ]] || usage
        need_bin "$slint"
        need_bin "$hit"
        run=$(mktemp -d "${TMPDIR:-/tmp}/foxy-editor-bench.XXXXXX")
        run=$(cd "$run" && pwd)
        report="$run/report.txt"
        (cd "$root" && sha256sum target/release/foxyxplorer target/release/examples/hit_bench) > "$run/binaries.sha256"
        echo "Report directory: $run"
        {
            echo '=== D6.9b headless (release) ==='
            metadata
            echo 'Executable checksums:'
            cat "$run/binaries.sha256"
        } | tee "$report"
        for n in 100001 1000001; do
            echo "=== Hit index: $n points ===" | tee -a "$report"
            "$hit" "$n" 2>&1 | tee "$run/hit-$n.txt" | tee -a "$report"
            grep -q '^\[hit\].*status=ok$' "$run/hit-$n.txt" || fail "Missing successful hit oracle for $n"
        done
        for n in 30000 100000 1000000; do
            echo "=== TrackList and vertices: $n points ===" | tee -a "$report"
            "$slint" --tracklist-bench "$n" --tracklist-fixture "$run/$n" 2>&1 | tee "$run/tracklist-$n.txt" | tee -a "$report"
            grep -q '^\[tracklist-bench\].*profile=release' "$run/tracklist-$n.txt" || fail "Not a release TrackList run: $n"
            grep -q '^\[tracklist-bench\] invariants=ok$' "$run/tracklist-$n.txt" || fail "Missing table invariants for $n"
            grep -q '^\[vertex-bench\] invariants=ok$' "$run/tracklist-$n.txt" || fail "Missing vertex invariants for $n"
        done
        (cd "$run" && sha256sum 30000/tracklist.foxy 100000/tracklist.foxy 1000000/tracklist.foxy > fixtures.sha256)
        verify_fixture
        echo 'D6.9b headless: status=ok' | tee -a "$report"
        echo "Report: $report"
        echo "GUI: bash foxy-slint/tools/editor-bench.sh gui '$run' 1000000 both"
        ;;
    gui)
        [[ $# -ge 2 && $# -le 4 ]] || usage
        run=$(cd "$2" && pwd)
        n=${3:-1000000}
        mode=${4:-both}
        case "$n" in 30000|100000|1000000) ;; *) usage;; esac
        case "$mode" in both) apps=(slint iced);; slint|iced) apps=("$mode");; *) usage;; esac
        [[ -f "$run/report.txt" && -f "$run/fixtures.sha256" && -f "$run/binaries.sha256" ]] || fail 'Use the directory from a successful editor-bench.sh headless run.'
        grep -q '^D6.9b headless: status=ok$' "$run/report.txt" || fail 'Headless run did not finish successfully.'
        verify_fixture
        for app in "${apps[@]}"; do
            if [[ "$app" == slint ]]; then
                need_bin "$slint"
                (cd "$root" && grep '  target/release/foxyxplorer$' "$run/binaries.sha256" | sha256sum --check --status) \
                    || fail 'Slint executable changed since headless run; repeat headless first.'
            else
                need_bin "$iced"
            fi
        done
        echo 'Only generated synthetic data will be opened, in separate writable copies and fresh XDG profiles.'
        echo 'Iced automatically requests OSM tiles. For this comparison, disconnect the network for BOTH apps.'
        echo 'Do not open real kits/sessions or enable network services in these test profiles.'
        echo 'Keep the same logical map viewport, DPI and scale in both apps; close each normally before the next.'
        read -r -p 'Ready to run the offline synthetic comparison? [yes/no] ' ready
        [[ "$ready" == yes ]] || fail 'GUI comparison canceled; no profiles created.'
        fixture="$run/$n/tracklist.foxy"
        for app in "${apps[@]}"; do
            profile=$(mktemp -d "$run/gui-$app-$n.XXXXXX")
            mkdir -p "$profile"/{config/foxy,cache,data,state,tmp,work}
            cp -- "$fixture" "$profile/work/tracklist.foxy"
            # Iced restores its profile checkpoint at startup; --session is a
            # Slint option only. Never point either adapter at the original.
            if [[ "$app" == iced ]]; then
                cp -- "$fixture" "$profile/config/foxy/session.foxy"
                command=("$iced" --perf)
            else
                command=("$slint" --session "$profile/work/tracklist.foxy")
            fi
            report="$profile/gui-report.txt"
            {
                echo "=== GUI $app $n points ==="
                metadata
                echo "desktop=${XDG_CURRENT_DESKTOP:-unset} session=${XDG_SESSION_TYPE:-unset} slint_backend=${SLINT_BACKEND:-default}"
                sha256sum "${command[0]}" "$profile/work/tracklist.foxy"
                echo "Isolated profile: $profile"
            } | tee "$report"
            echo 'Scenario: same viewport; pan/zoom twice, select track, D, TrackList, scroll, select all/clear, move one vertex, Undo/Redo, cancel, save/reopen copy.'
            if [[ "$app" == iced ]]; then
                echo 'In Iced, use Copy report in the performance panel after the scenario; save the text separately.'
            fi
            echo "Close $app normally to continue. Test log: $report"
            timer=()
            if [[ -x /usr/bin/time ]]; then timer=(/usr/bin/time -v); else echo 'GNU time unavailable; whole-process peak RSS not collected.' | tee -a "$report"; fi
            status=0
            (cd "$profile/work" && env XDG_CONFIG_HOME="$profile/config" XDG_CACHE_HOME="$profile/cache" \
                XDG_DATA_HOME="$profile/data" XDG_STATE_HOME="$profile/state" TMPDIR="$profile/tmp" \
                FOXY_TRACKLIST_PERF=1 "${timer[@]}" "${command[@]}") 2>&1 | tee -a "$report" || status=$?
            verify_fixture
            echo "exit_status=$status original_fixtures=unchanged" | tee -a "$report"
            [[ $status == 0 ]] || fail "$app exited with an error; see $report"
            echo "GUI log: $report"
        done
        echo 'GUI processes completed; manual checks and timing comparison are still required.'
        ;;
    *) usage;;
esac
