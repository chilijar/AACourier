#!/bin/bash
# Build the opt-in Cubie A7Z hardware transcoder without changing Zero 3W sources.
set -euo pipefail
scripts=$(cd "$(dirname "$0")" && pwd)
exec "$scripts/../../radxa-zero-3w/scripts/build-diplay-aarch64.sh" --a733-native-avc
