#!/bin/bash
# Stands in for the runner's run.sh: writes down the environment it was
# started with, then listens for jobs until it is stopped, or, when it
# is ephemeral, takes its one job and exits as the runner does after it.
#
# A persistent runner registered with the label `on-a-job` takes a job as
# soon as it listens, and runs it for as long as it is up: a job a test
# can find running however long it takes to look. It says so as the
# runner does, the time first, which is what the panel tells it by.
#
# One registered with `prints-its-log` as well does what a runner told to
# print its diagnostic log does, as GitHub's image tells its runners and
# the panel tells them not to: the program that runs the job writes line
# upon line after the one that names the job, which is soon out of sight.
env > run.env
echo "Listening for Jobs"

if [ "${RUNNER_EPHEMERAL:-false}" = true ]; then
  sleep 3
  echo "Job completed"
  exit 0
fi

labelled() {
  case ",${RUNNER_LABELS:-}," in *,"$1",*) return 0 ;; esac
  return 1
}

now() {
  date -u '+%Y-%m-%d %H:%M:%SZ'
}

working=false
if labelled on-a-job; then
  echo "$(now): Running job: build (linux, x64)"
  if labelled prints-its-log; then
    working=true
    started=$(now)
    for _ in $(seq 300); do
      echo "[WORKER $started INFO JobRunner] Starting the job"
    done
  fi
fi

trap 'echo "Runner stopped"; exit 0' TERM INT
while :; do
  if [ "$working" = true ]; then
    echo "[WORKER $(now) INFO HostContext] Well known directory 'Work': '/home/runner/_work'"
  fi
  sleep 1 &
  wait $!
done
