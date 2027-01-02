#!/usr/bin/env bash
# The browser release gate (refusal plan §8): build and start the isolated validation stack from
# this checkout, wait for health, run the Playwright scenarios against it, save the evidence, then
# remove only this run's containers, networks and volumes.
#
#   validation/run-refusal-e2e.sh
#
# Needs Docker with Compose v2, Node 20+, Python 3 with Pillow, and a Japanese font (fc-list :lang=ja).
# No secrets: every credential is a dummy written for the run, and the only model provider is the
# mock router. Nothing from the corpus is used; the page is drawn by fixtures/synthetic_page.py.
#
# Environment (all optional):
#   GATE_MODELS_DIR   a directory already holding yolo11n_bubble.onnx, ctd_seg_dyn.onnx and
#                     lama_aot.onnx. Unset: built from their public sources with
#                     worker/scripts/build_model_assets.sh (needs torch/ultralytics/onnx in python).
#   GATE_SKIP_BUILD   1 when the images were built beforehand (CI builds them with a layer cache).
#   GATE_KEEP         1 to leave the stack running after the tests, for debugging.
#   GATE_RUN_ID       names the run; default: a timestamp.
#   GATE_FONT         a CJK font file for the synthetic page.
#   GATE_HTTP_PORT / GATE_MOCK_PORT   loopback ports (default 18098 / 18099).
#
# Evidence lands in validation/.runs/<run id>/evidence: the settings and scenario of each case,
# job receipts, the mock router's journal (metadata only), Queue and Reader screenshots, the final
# rendered PNGs, and every service's log.
set -euo pipefail

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
root=$(cd "$here/.." && pwd)
run_id=${GATE_RUN_ID:-$(date -u +%Y%m%dT%H%M%SZ)}
run_dir="$here/.runs/$run_id"
evidence="$run_dir/evidence"
mkdir -p "$evidence/logs" "$run_dir/secrets" "$run_dir/pages"

export GATE_PROJECT="tlgate-$(echo "$run_id" | tr '[:upper:]' '[:lower:]' | tr -c 'a-z0-9\n' '-')"
export GATE_SECRETS_DIR="$run_dir/secrets"
export GATE_HTTP_PORT=${GATE_HTTP_PORT:-18098}
export GATE_MOCK_PORT=${GATE_MOCK_PORT:-18099}
export GATE_WORKER_DIR=${GATE_WORKER_DIR:-$root/worker}
compose=(docker compose -f "$here/compose.yml" -p "$GATE_PROJECT")

log() { printf '[gate] %s\n' "$*"; }

cleanup() {
  local status=$?
  log "collecting service logs"
  for service in backend worker page-renderer mock-router db redis seaweedfs; do
    "${compose[@]}" logs --no-color --timestamps "$service" >"$evidence/logs/$service.log" 2>&1 || true
  done
  "${compose[@]}" ps -a >"$evidence/logs/ps.txt" 2>&1 || true
  if [ "${GATE_KEEP:-0}" = 1 ]; then
    log "GATE_KEEP=1: leaving $GATE_PROJECT running; remove it with: ${compose[*]} down -v"
  else
    log "removing $GATE_PROJECT"
    "${compose[@]}" --profile warm down -v --remove-orphans >/dev/null 2>&1 || true
  fi
  log "evidence: $evidence"
  exit "$status"
}
trap cleanup EXIT

# --- dummy credentials, this run only ---------------------------------------------------------
rand() { od -An -N24 -tx1 /dev/urandom | tr -d ' \n'; }
for name in db_password minio_password internal_api_token worker_api_secret; do
  rand >"$GATE_SECRETS_DIR/$name.txt"
done
printf '%s%s' "$(rand)" "$(rand)" >"$GATE_SECRETS_DIR/jwt_secret.txt"
# The mock router accepts any key; these only satisfy "is a key configured".
printf '{"OPENROUTER_API_KEY": "gate-dummy-%s", "ANTHROPIC_API_KEY": "gate-dummy-%s"}\n' "$(rand)" "$(rand)" \
  >"$GATE_SECRETS_DIR/api_keys.json"
chmod 644 "$GATE_SECRETS_DIR"/*

# --- local models -------------------------------------------------------------------------------
if [ -z "${GATE_MODELS_DIR:-}" ]; then
  export GATE_MODELS_DIR="$run_dir/models"
  log "building the local models from their public sources"
  "$GATE_WORKER_DIR/scripts/build_model_assets.sh" --allow-yolo-drift "$GATE_MODELS_DIR"
fi
for model in yolo11n_bubble ctd_seg_dyn lama_aot; do
  [ -s "$GATE_MODELS_DIR/$model.onnx" ] || { log "missing $GATE_MODELS_DIR/$model.onnx"; exit 1; }
done

# --- synthetic pages: one fresh image per scenario run ------------------------------------------
font_args=()
[ -n "${GATE_FONT:-}" ] && font_args=(--font "$GATE_FONT")
for variant in $(seq 1 40); do
  python3 "$here/fixtures/synthetic_page.py" --out "$run_dir/pages/page-$variant.png" --variant "$variant" "${font_args[@]}"
done

# --- stack --------------------------------------------------------------------------------------
if [ "${GATE_SKIP_BUILD:-0}" != 1 ]; then
  log "building images"
  "${compose[@]}" build
fi
log "fetching the text detector (the only step with a route out)"
"${compose[@]}" --profile warm run --rm warm-ocr
log "starting $GATE_PROJECT"
"${compose[@]}" up -d --wait --wait-timeout 600

# --- browser ------------------------------------------------------------------------------------
log "running Playwright"
cd "$here/e2e"
[ -d node_modules ] || npm ci --no-audit --no-fund
GATE_BASE_URL="http://127.0.0.1:$GATE_HTTP_PORT/tlhub" \
  GATE_MOCK_URL="http://127.0.0.1:$GATE_MOCK_PORT" \
  GATE_EVIDENCE_DIR="$evidence" \
  GATE_PAGES_DIR="$run_dir/pages" \
  GATE_RUN_DIR="$run_dir" \
  npx playwright test || {
  status=$?
  # The page's accessibility snapshot at each failure, so a CI log alone shows what was on screen.
  find "$evidence/playwright" -name error-context.md -exec sh -c 'echo "--- $1"; cat "$1"' _ {} \;
  exit "$status"
}
