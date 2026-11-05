#!/usr/bin/env bash
# Status of the last runs on main (CLAUDE.md: any red on main blocks reporting a spec done).
#
#   scripts/ci-status.sh [-L N] [BRANCH]     default: the last 5 runs on main
#
# For each run it shows `gh run list`'s view plus a verdict:
#   green     success
#   running   queued or in progress (wait)
#   queued    not successful only because jobs were cancelled before a runner picked them up
#             (no step ran): not a code failure; retry-queued.yml re-runs them (or run
#             `gh run rerun <id> --failed`). Still blocking until it is green.
#   RED       a job ran and failed (or was cancelled while running): a real red, blocking
# Exit status: 0 all green, 1 any RED, 2 something running or queued (no RED).
set -euo pipefail
N=5
if [[ "${1:-}" == -L ]]; then N=$2; shift 2; fi
BRANCH=${1:-main}

gh run list -b "$BRANCH" -L "$N"
echo
status=0
while IFS=$'\t' read -r id name st concl sha attempt; do
  if [[ "$st" != completed ]]; then
    verdict=running
    [[ $status -eq 0 ]] && status=2
  elif [[ "$concl" == success || "$concl" == skipped ]]; then
    verdict=green
  else
    q=$(gh api --paginate "repos/{owner}/{repo}/actions/runs/$id/attempts/$attempt/jobs" --jq '.jobs[]' | jq -s '
      [.[] | select(.conclusion != "success" and .conclusion != "skipped")] as $bad |
      ($bad | map(select(.conclusion == "cancelled" and
        ((.steps // []) | map(select(.conclusion != null and .conclusion != "skipped")) | length) == 0)) | length) as $q |
      if ($bad | length) > 0 and ($bad | length) == $q then "queued" else "RED" end')
    verdict=${q//\"/}
    if [[ $verdict == RED ]]; then status=1; elif [[ $status -eq 0 ]]; then status=2; fi
  fi
  printf '%-8s %-14s %s attempt %s  run %s\n' "$verdict" "$name" "$sha" "$attempt" "$id"
done < <(gh run list -b "$BRANCH" -L "$N" --json databaseId,workflowName,status,conclusion,headSha,attempt \
  --jq '.[] | [.databaseId, .workflowName, .status, (if (.conclusion // "") == "" then "-" else .conclusion end), .headSha[0:7], .attempt] | @tsv')
exit $status
