#!/usr/bin/env bash
# D6.3g: use a fresh process for each size. Test files and logs are outside
# the repository. GUI runs use fresh XDG config/cache directories (Linux).
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
bin="$root/target/release/foxy-desktop"
if [[ ! -x "$bin" ]]; then
    echo "Build first: cargo build -p foxy-slint --bin foxy-desktop --release --locked" >&2
    exit 1
fi
sizes=(30000 100000 1000000)
mode=${1:-headless}
case "$mode" in
    headless)
        if [[ $# -gt 1 ]]; then echo "Usage: $0 [headless]" >&2; exit 2; fi
        run=$(mktemp -d "${TMPDIR:-/tmp}/foxy-tracklist-bench.XXXXXX")
        report="$run/report.txt"
        echo "Report directory: $run"
        {
            echo "=== D6.3g headless ==="
            uname -smr
            if [[ -r /proc/cpuinfo ]]; then grep -m1 '^model name' /proc/cpuinfo || true; fi
            if command -v rustc >/dev/null; then rustc --version; fi
            echo "TZ=${TZ:-system} LANG=${LANG:-unset}"
            git -C "$root" rev-parse --short HEAD 2>/dev/null || true
        } | tee "$report"
        for n in "${sizes[@]}"; do
            echo "=== $n points ===" | tee -a "$report"
            "$bin" --tracklist-bench "$n" --tracklist-fixture "$run/$n" 2>&1 | tee -a "$report"
        done
        echo "Report: $report"
        echo "GUI: bash foxy-slint/tools/tracklist-bench.sh gui '$run'"
        ;;
    gui)
        if [[ $# -lt 2 || $# -gt 3 || $(uname -s) != Linux ]]; then
            echo "Usage on Linux: $0 gui REPORT_DIRECTORY [30000|100000|1000000]" >&2
            exit 2
        fi
        run=$(cd "$2" && pwd)
        report="$run/report.txt"
        [[ -f "$report" ]] || { echo "Missing headless report" >&2; exit 2; }
        if [[ $# == 3 ]]; then
            case "$3" in 30000|100000|1000000) sizes=("$3");; *) exit 2;; esac
        fi
        for n in "${sizes[@]}"; do
            fixture="$run/$n/tracklist.foxy"
            [[ -f "$fixture" ]] || { echo "Missing fixture: $fixture" >&2; exit 2; }
            profile=$(mktemp -d "$run/gui-$n.XXXXXX")
            mkdir -p "$profile/config" "$profile/cache"
            {
                echo "=== GUI $n points ==="
                echo "desktop=${XDG_CURRENT_DESKTOP:-unset} session=${XDG_SESSION_TYPE:-unset} backend=${SLINT_BACKEND:-default}"
                echo "Isolated XDG profile: $profile"
            } | tee -a "$report"
            echo "Open TrackList, scroll, select all, clear, edit one point and Undo; then close the application."
            timer=()
            if [[ -x /usr/bin/time ]]; then timer=(/usr/bin/time -v); fi
            env XDG_CONFIG_HOME="$profile/config" XDG_CACHE_HOME="$profile/cache" FOXY_TRACKLIST_PERF=1 \
                "${timer[@]}" "$bin" --session "$fixture" 2>&1 | tee -a "$report"
        done
        echo "Report: $report"
        ;;
    *) echo "Usage: $0 [headless | gui REPORT_DIRECTORY [POINTS]]" >&2; exit 2;;
esac
