#!/bin/bash
# podman pulls <image>, up to three times: quay.io's CDN sometimes drops a blob midway.
# Usage: tests/pull.sh <image>
set -euo pipefail
for try in 1 2 3; do
    podman pull -q "$1" > /dev/null && exit
    [ "$try" = 3 ] || sleep 30
done
exit 1
