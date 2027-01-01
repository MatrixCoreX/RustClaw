#!/usr/bin/env bash
# Shared by the Linux desktop and ARM component jobs. Ship the same prompt
# revisions that were exercised by the planner and verifier regression tests.
set -euo pipefail

stage=${1:?missing component staging directory}
shift
inputs=(
    configs/skills_registry.toml
    prompts/layers/generated/skills/fs_basic.md
    prompts/layers/generated/skills/write_file.md
    prompts/layers/overlays/transcript_revision_prompt.md
    prompts/layers/overlays/native_action_protocol.md
    prompts/layers/overlays/single_plan_execution_prompt.md
    prompts/layers/overlays/loop_incremental_plan_prompt.md
    prompts/layers/overlays/answer_verifier_prompt.md
    prompts/layers/overlays/answer_verifier_retry_prompt.md
)
git archive HEAD "${inputs[@]}" "$@" | tar -x -C "$stage"
for path in "${inputs[@]}"; do
    git show "HEAD:$path" | cmp - "$stage/$path"
done
