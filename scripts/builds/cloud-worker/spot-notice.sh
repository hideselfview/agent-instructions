#!/bin/bash
# Waits for AWS's notice that it takes this spot instance back, which comes
# two minutes before, then stops builds-worker.service: the stop sends the
# worker SIGINT, so it takes no new step (setup.sh).
# builds-spot-notice.service runs it.
set -euo pipefail
METADATA=http://169.254.169.254/latest

while :; do
  token=$(curl -sS --fail --max-time 2 -X PUT "$METADATA/api/token" \
    -H 'X-aws-ec2-metadata-token-ttl-seconds: 60')
  reply=$(curl -sS --max-time 2 -w '\n%{http_code}' \
    -H "X-aws-ec2-metadata-token: $token" "$METADATA/meta-data/spot/instance-action")
  case ${reply##*$'\n'} in
    200) break ;;
    # No notice.
    404) sleep 5 ;;
    *)
      echo "the request for the spot notice answered $reply" >&2
      exit 1
      ;;
  esac
done

echo "$(date -u +%FT%TZ) spot notice: ${reply%$'\n'*}" | tee -a /var/lib/builds/logs/spot-notice.log
systemctl stop --no-block builds-worker.service
# Stays up, so that systemd does not start it again to read the same notice.
exec sleep infinity
