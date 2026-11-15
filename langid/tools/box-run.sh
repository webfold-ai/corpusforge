#!/bin/bash
# Build on the box, retrain the model there, and run a harness mode there. One command, because
# `box-cargo.sh` rsyncs the worktree with `--delete`, so anything the previous run produced under
# data/ is gone by the time the next one starts and the model has to be rebuilt every time.
#
#   ./tools/box-run.sh [eval|bench|cold]
set -uo pipefail
WT=/home/ctown/orca/workspaces/projects/langid/worktrees/langid-wt
MODE=${1:-bench}
export SSH_AUTH_SOCK=/run/user/1000/gcr/ssh
BOX_EXTRA=/home/ctown/projects/hashtrinity KEEP=1 \
	bash /home/ctown/projects/rivet/.orchestration/box-cargo.sh "$WT" build --release \
	--manifest-path langid/Cargo.toml 2>&1 | grep -A8 -E "^error" && exit 1
ssh -o BatchMode=yes -o ConnectTimeout=10 root@10.0.63.45 "cd $WT && \
	taskset -c 0-7 /root/box-target/langid/release/langid-train \
		--train data/split/train.jsonl --validation data/split/validation.jsonl \
		--model-out data/model.langid 2>&1 | tail -4 && \
	LANGID_ROUNDS=\${LANGID_ROUNDS:-21} LANGID_THREADS=\${LANGID_THREADS:-8} \
	taskset -c 0-7 /root/box-target/langid/release/langid-harness $MODE data/model.langid"
