#!/usr/bin/env bash
# Installs Ubuntu packages on a CI machine: ci-packages.sh <package>...
# A mirror that does not answer holds apt for ever (seen 2026-12-26: more than 30 minutes), so each try has
# a time limit, and there are three.
set -u
export DEBIAN_FRONTEND=noninteractive
opts=(-o Acquire::Retries=3 -o Acquire::http::Timeout=30 -o Acquire::https::Timeout=30 -o DPkg::Lock::Timeout=120)
for try in 1 2 3; do
  sudo timeout -k 10 180 apt-get "${opts[@]}" update &&
    sudo timeout -k 10 480 apt-get "${opts[@]}" install --no-install-recommends -y "$@" && exit 0
  echo "ci-packages: try $try failed or took too long"
  # The machine's list of packages can be damaged (seen 2026-12-29 on a fresh one, before anything of ours): then the
  # one before it is taken, and what it does not know is unpacked again.
  dpkg-query -l > /dev/null 2>&1 || sudo cp /var/lib/dpkg/status-old /var/lib/dpkg/status
  # What an ended try left half done.
  sudo timeout -k 10 120 dpkg --configure -a
  sudo timeout -k 10 240 apt-get "${opts[@]}" --fix-broken install -y
  sleep $((try * 10))
done
exit 1
