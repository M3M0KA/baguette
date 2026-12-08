#!/usr/bin/env bash
set -euo pipefail

# Compares Baguette `--release` binary runtime performance against `rustc -O`
# reference implementations (<= 5% runtime parity target).

SUITE="all"
ITERS=5
WARMUP=1
MAX_OVERHEAD_PCT="5.0"
BAG_BIN=""

usage() {
    cat <<'EOF'
Usage: bench/run_benchmarks.sh [options]

Options:
  --suite <all|core|m7>      Benchmark suite to run (default: all)
  --iters <N>                Number of timed iterations (default: 5)
  --iterations <N>           Alias for --iters
  --warmup <N>               Number of warmup runs (default: 1)
  --max-overhead-pct <PCT>   Maximum allowed overhead % vs rustc -O (default: 5.0)
  --bag-bin <PATH>           Explicit path to bag compiler binary
  -h, --help                 Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --suite)
            [[ $# -ge 2 ]] || { echo "Error: missing value after $1" >&2; exit 2; }
            SUITE="$2"
            shift 2
            ;;
        --suite=*)
            SUITE="${1#*=}"
            shift
            ;;
        --iters|--iterations)
            [[ $# -ge 2 ]] || { echo "Error: missing value after $1" >&2; exit 2; }
            ITERS="$2"
            shift 2
            ;;
        --iters=*|--iterations=*)
            ITERS="${1#*=}"
            shift
            ;;
        --warmup)
            [[ $# -ge 2 ]] || { echo "Error: missing value after $1" >&2; exit 2; }
            WARMUP="$2"
            shift 2
            ;;
        --warmup=*)
            WARMUP="${1#*=}"
            shift
            ;;
        --max-overhead-pct)
            [[ $# -ge 2 ]] || { echo "Error: missing value after $1" >&2; exit 2; }
            MAX_OVERHEAD_PCT="$2"
            shift 2
            ;;
        --max-overhead-pct=*)
            MAX_OVERHEAD_PCT="${1#*=}"
            shift
            ;;
        --bag-bin)
            [[ $# -ge 2 ]] || { echo "Error: missing value after $1" >&2; exit 2; }
            BAG_BIN="$2"
            shift 2
            ;;
        --bag-bin=*)
            BAG_BIN="${1#*=}"
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Error: unknown argument '$1'" >&2
            usage >&2
            exit 2
            ;;
    esac
done

case "$SUITE" in
    all|core|m7) ;;
    *)
        echo "Error: invalid --suite '$SUITE' (expected all, core, or m7)" >&2
        exit 2
        ;;
esac

if ! [[ "$ITERS" =~ ^[0-9]+$ ]] || [[ "$ITERS" -lt 1 ]]; then
    echo "Error: --iters must be a positive integer (got '$ITERS')" >&2
    exit 2
fi
if ! [[ "$WARMUP" =~ ^[0-9]+$ ]]; then
    echo "Error: --warmup must be a non-negative integer (got '$WARMUP')" >&2
    exit 2
fi
if ! awk -v v="$MAX_OVERHEAD_PCT" 'BEGIN { exit !(v ~ /^[-+]?[0-9]+([.][0-9]+)?$/) }'; then
    echo "Error: --max-overhead-pct must be numeric (got '$MAX_OVERHEAD_PCT')" >&2
    exit 2
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
PROGRAMS_DIR="$SCRIPT_DIR/programs"
TMP_BASE="${TMPDIR:-/tmp}"
TMP_DIR="$(mktemp -d "${TMP_BASE%/}/bag_bench_$$.XXXXXX")"

cleanup() {
    rm -rf "$TMP_DIR"
}
trap cleanup EXIT

EXE_SUFFIX=""
case "$(uname -s 2>/dev/null || echo Linux)" in
    MINGW*|MSYS*|CYGWIN*) EXE_SUFFIX=".exe" ;;
esac

resolve_bag_binary() {
    local explicit="$1"
    if [[ -n "$explicit" ]]; then
        if [[ -f "$explicit" ]]; then
            local dir
            dir="$(cd "$(dirname "$explicit")" && pwd)"
            printf '%s/%s\n' "$dir" "$(basename "$explicit")"
            return 0
        fi
        echo "Error: explicit --bag-bin not found: $explicit" >&2
        exit 1
    fi

    if command -v cargo >/dev/null 2>&1; then
        echo "Building release bag binary..." >&2
        cargo build --release --manifest-path "$REPO_ROOT/Cargo.toml" -p bag-driver --bin bag >/dev/null
    fi

    local target_dir="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
    local candidates=(
        "$target_dir/release/bag${EXE_SUFFIX}"
        "$target_dir/release/bag"
        "$target_dir/debug/bag${EXE_SUFFIX}"
        "$target_dir/debug/bag"
        "$REPO_ROOT/target/release/bag${EXE_SUFFIX}"
        "$REPO_ROOT/target/release/bag"
        "$REPO_ROOT/target/debug/bag${EXE_SUFFIX}"
        "$REPO_ROOT/target/debug/bag"
    )
    local c
    for c in "${candidates[@]}"; do
        if [[ -x "$c" && -f "$c" ]]; then
            printf '%s\n' "$c"
            return 0
        fi
    done

    if command -v bag >/dev/null 2>&1; then
        command -v bag
        return 0
    fi

    return 1
}

HAS_DATE_NS=0
if [[ "$(date +%s%N 2>/dev/null || true)" =~ ^[0-9]{10,}$ ]]; then
    HAS_DATE_NS=1
fi

now_ns() {
    if [[ "$HAS_DATE_NS" -eq 1 ]]; then
        date +%s%N
    elif command -v python3 >/dev/null 2>&1; then
        python3 -c 'import time; print(time.monotonic_ns())'
    else
        awk 'BEGIN { srand(); printf "%.0f\n", systime() * 1000000000 }'
    fi
}

trim_stdout() {
    tr -d '\r' | awk '
        { lines[NR] = $0 }
        END {
            start = 1
            while (start <= NR && lines[start] ~ /^[[:space:]]*$/) start++
            end = NR
            while (end >= start && lines[end] ~ /^[[:space:]]*$/) end--
            for (i = start; i <= end; i++) {
                if (i == start) sub(/^[[:space:]]+/, "", lines[i])
                if (i == end) sub(/[[:space:]]+$/, "", lines[i])
                printf "%s%s", lines[i], (i < end ? "\n" : "")
            }
        }
    '
}

# Usage: measure_binary <exe_path> <out_median_var> <out_min_var> <out_stdout_var>
measure_binary() {
    local exe_path="$1"
    local __median_var="$2"
    local __min_var="$3"
    local __stdout_var="$4"

    local stdout_ref=""
    local have_stdout=0
    local raw_out=""
    local w
    for ((w = 0; w < WARMUP; w++)); do
        if ! raw_out="$("$exe_path")"; then
            echo "Error: binary $exe_path failed during warmup" >&2
            return 1
        fi
        stdout_ref="$(printf '%s\n' "$raw_out" | trim_stdout)"
        have_stdout=1
    done

    local samples=()
    local i t0 t1 elapsed_ms
    for ((i = 0; i < ITERS; i++)); do
        t0="$(now_ns)"
        if ! raw_out="$("$exe_path")"; then
            echo "Error: binary $exe_path failed during timed run" >&2
            return 1
        fi
        t1="$(now_ns)"
        if [[ "$have_stdout" -eq 0 ]]; then
            stdout_ref="$(printf '%s\n' "$raw_out" | trim_stdout)"
            have_stdout=1
        fi
        elapsed_ms="$(awk -v t0="$t0" -v t1="$t1" 'BEGIN { printf "%.6f", (t1 - t0) / 1000000.0 }')"
        samples+=("$elapsed_ms")
    done

    local stats
    stats="$(printf '%s\n' "${samples[@]}" | sort -n | awk '
        { a[NR] = $1 }
        END {
            if (NR == 0) {
                printf "0.000\t0.000"
            } else {
                if (NR % 2 == 1) {
                    med = a[(NR + 1) / 2]
                } else {
                    med = (a[NR / 2] + a[NR / 2 + 1]) / 2.0
                }
                printf "%.3f\t%.3f", med, a[1]
            }
        }
    ')"

    local med_val min_val
    med_val="${stats%%$'\t'*}"
    min_val="${stats#*$'\t'}"

    printf -v "$__median_var" '%s' "$med_val"
    printf -v "$__min_var" '%s' "$min_val"
    printf -v "$__stdout_var" '%s' "$stdout_ref"
}

RUSTC_VER="$(rustc --version)"
RESOLVED_BAG=""
if RESOLVED_BAG="$(resolve_bag_binary "$BAG_BIN")"; then
    :
else
    RESOLVED_BAG=""
fi

echo "Baguette Benchmark Suite"
echo "  suite:      $SUITE"
echo "  rustc:      $RUSTC_VER"
if [[ -n "$RESOLVED_BAG" ]]; then
    echo "  bag:        $RESOLVED_BAG"
else
    echo "  bag:        <not found; running rustc reference baselines only>"
fi
echo "  iterations: $ITERS (warmup: $WARMUP), parity target: <= ${MAX_OVERHEAD_PCT}%"
echo ""

RS_FILES=()
while IFS= read -r rs_path; do
    base="$(basename "$rs_path" .rs)"
    case "$SUITE" in
        core)
            [[ "$base" == m7_* ]] && continue
            ;;
        m7)
            [[ "$base" != m7_* ]] && continue
            ;;
        all)
            ;;
    esac
    RS_FILES+=("$rs_path")
done < <(find "$PROGRAMS_DIR" -maxdepth 1 -type f -name '*.rs' | LC_ALL=C sort)

if [[ ${#RS_FILES[@]} -eq 0 ]]; then
    echo "Error: no benchmark programs matched suite '$SUITE' under $PROGRAMS_DIR" >&2
    exit 1
fi

ROW_BENCH=()
ROW_RS_MED=()
ROW_BAG_MED=()
ROW_OVERHEAD=()
ROW_STATUS=()
ROW_STDOUT=()
PARITY_FAILED=0

for rs_file in "${RS_FILES[@]}"; do
    name="$(basename "$rs_file" .rs)"
    bag_file="$PROGRAMS_DIR/$name.bag"
    rs_exe="$TMP_DIR/${name}_rs${EXE_SUFFIX}"

    rustc --edition 2021 -C opt-level=3 -C lto=fat -C codegen-units=1 "$rs_file" -o "$rs_exe"

    rs_median=""
    rs_min=""
    rs_stdout=""
    measure_binary "$rs_exe" rs_median rs_min rs_stdout

    bag_median_disp="N/A"
    overhead_str="N/A"
    status="RS-ONLY"

    if [[ -n "$RESOLVED_BAG" && -f "$bag_file" ]]; then
        bag_exe="$TMP_DIR/${name}_bag${EXE_SUFFIX}"
        if ! "$RESOLVED_BAG" build --release "$bag_file" -o "$bag_exe"; then
            status="BAG-BUILD-FAIL"
            PARITY_FAILED=1
        else
            bag_median=""
            bag_min=""
            bag_stdout=""
            measure_binary "$bag_exe" bag_median bag_min bag_stdout
            bag_median_disp="${bag_median} ms"

            if [[ "$bag_stdout" != "$rs_stdout" ]]; then
                status="STDOUT-MISMATCH"
                PARITY_FAILED=1
            else
                overhead_calc="$(awk -v bag="$bag_median" -v rs="$rs_median" -v max_pct="$MAX_OVERHEAD_PCT" '
                    BEGIN {
                        denom = ((rs + 0) > 0.001) ? (rs + 0) : 0.001
                        ov = (((bag + 0) - (rs + 0)) / denom) * 100.0
                        if (ov > -0.005 && ov < 0.005) {
                            ov_str = "0.00%"
                        } else {
                            ov_str = sprintf("%+.2f%%", ov)
                        }
                        over = (ov > (max_pct + 0)) ? 1 : 0
                        printf "%s\t%d", ov_str, over
                    }
                ')"
                overhead_str="${overhead_calc%%$'\t'*}"
                is_over="${overhead_calc#*$'\t'}"
                if [[ "$is_over" -eq 1 ]]; then
                    status="OVER-TARGET"
                    PARITY_FAILED=1
                else
                    status="PASS"
                fi
            fi
        fi
    fi

    ROW_BENCH+=("$name")
    ROW_RS_MED+=("${rs_median} ms")
    ROW_BAG_MED+=("$bag_median_disp")
    ROW_OVERHEAD+=("$overhead_str")
    ROW_STATUS+=("$status")
    ROW_STDOUT+=("${rs_stdout//$'\n'/ | }")
done

printf "%-20s  %-12s  %-12s  %-10s  %-15s  %s\n" \
    "Benchmark" "RustMedian" "BagMedian" "Overhead" "Status" "Stdout"
printf "%-20s  %-12s  %-12s  %-10s  %-15s  %s\n" \
    "--------------------" "------------" "------------" "----------" "---------------" "------"
for idx in "${!ROW_BENCH[@]}"; do
    printf "%-20s  %-12s  %-12s  %-10s  %-15s  %s\n" \
        "${ROW_BENCH[$idx]}" \
        "${ROW_RS_MED[$idx]}" \
        "${ROW_BAG_MED[$idx]}" \
        "${ROW_OVERHEAD[$idx]}" \
        "${ROW_STATUS[$idx]}" \
        "${ROW_STDOUT[$idx]}"
done
echo ""

if [[ "$PARITY_FAILED" -ne 0 ]]; then
    echo "Error: one or more Baguette benchmarks failed parity or stdout verification." >&2
    exit 1
fi
