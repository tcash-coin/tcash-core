#!/usr/bin/env bash
# Docker HEALTHCHECK of the `tcash-node` image: zebrad's /healthy endpoint (it answers 200 when
# the node has at least HEALTH_MIN_PEERS recently live peers). Uses bash's /dev/tcp, so the image
# needs no HTTP client.
set -u
exec 3<>/dev/tcp/127.0.0.1/8080 || { echo "zebrad's health endpoint is not listening"; exit 1; }
printf 'GET /healthy HTTP/1.0\r\nHost: localhost\r\n\r\n' >&3
response=$(timeout 5 cat <&3 | tr -d '\r')
case "$response" in
  "HTTP/1."?" 200"*) exit 0 ;;
  *) echo "unhealthy: $(printf '%s\n' "$response" | sed -n '1p;$p' | tr '\n' ' ')"; exit 1 ;;
esac
