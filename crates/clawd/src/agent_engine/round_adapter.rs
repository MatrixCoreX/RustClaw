use super::*;

pub(super) async fn run_agent_round(
    state: &AppState,
    task: &ClaimedTask,
    goal: &str,
    user_text: &str,
    policy: &mut AgentLoopGuardPolicy,
    task_budget_policy: &crate::task_budget_contract::TaskBudgetPolicy,
    loop_state: &mut LoopState,
    agent_run_context: Option<&AgentRunContext>,
    initial_plan: Option<&crate::PlanResult>,
) -> Result<RoundOutcome, String> {
    let mut host = ServiceRound {
        state,
        task,
        goal,
        user_text,
        policy,
        task_budget_policy,
        agent_run_context,
        initial_plan,
    };
    Box::pin(agent_sdk::run_round(&mut host, loop_state))
        .await
        .map_err(agent_sdk::Failure::into_inner)
}

struct ServiceRound<'a> {
    state: &'a AppState,
    task: &'a ClaimedTask,
    goal: &'a str,
    user_text: &'a str,
    policy: &'a mut AgentLoopGuardPolicy,
    task_budget_policy: &'a crate::task_budget_contract::TaskBudgetPolicy,
    agent_run_context: Option<&'a AgentRunContext>,
    initial_plan: Option<&'a crate::PlanResult>,
}
impl agent_sdk::Model for ServiceRound<'_> {
    async fn plan(&mut self, loop_state: &mut LoopState) -> Result<Self::Plan, String> {
        let (state, task, goal, user_text, policy, agent_run_context, initial_plan) = (
            self.state,
            self.task,
            self.goal,
            self.user_text,
            &*self.policy,
            self.agent_run_context,
            self.initial_plan,
        );
        info!(
            "loop_round_start task_id={} round={} total_steps={} tool_calls_total={}",
            task.task_id,
            loop_state.round_no,
            loop_state.total_steps_executed,
            loop_state.tool_calls_total
        );
        prepare_round_actions(
            state,
            task,
            goal,
            user_text,
            policy,
            loop_state,
            agent_run_context,
            initial_plan,
        )
        .await
    }
}
impl agent_sdk::StateStore for ServiceRound<'_> {
    type State = LoopState;
    type Plan = crate::agent_engine::prepare_round::PreparedRoundActions;
    type Output = RoundOutcome;
    type Error = String;
    fn check(&mut self, _: &LoopState) -> Result<(), agent_sdk::Failure<String>> {
        ensure_task_running(self.state, self.task).map_err(|e| {
            if e == crate::agent_engine::TASK_CANCELED_ERR {
                agent_sdk::Failure::Canceled(e)
            } else {
                agent_sdk::Failure::State(e)
            }
        })
    }
    fn record(
        &mut self,
        loop_state: &mut LoopState,
        prepared_round: &Self::Plan,
    ) -> Result<(), String> {
        let (state, task, goal, user_text, policy, task_budget_policy) = (
            self.state,
            self.task,
            self.goal,
            self.user_text,
            &mut *self.policy,
            self.task_budget_policy,
        );
        push_round_trace(loop_state, goal, prepared_round);
        for resolution in &prepared_round.verify_result.capability_resolutions {
            let step_in_round = resolution.plan_step_index + 1;
            let mut observation = resolution.record.dispatch_observation(
                loop_state.round_no,
                loop_state.total_steps_executed + step_in_round,
                step_in_round,
            );
            if let Some(object) = observation.as_object_mut() {
                object.insert(
                    "plan_step_id".to_string(),
                    serde_json::Value::String(resolution.plan_step_id.clone()),
                );
                object.insert(
                    "resolution_stage".to_string(),
                    serde_json::Value::String("verify".to_string()),
                );
            }
            loop_state.task_observations.push(observation);
        }
        crate::agent_engine::plan_verifier_observation::record_plan_verifier_rejection_observation(
            state,
            loop_state,
            &prepared_round.plan_result,
            &prepared_round.verify_result,
        );
        crate::task_event_transport::publish_loop_state_snapshot(
            state, task, user_text, loop_state,
        );
        record_agent_loop_decision_envelope_output_vars(loop_state, &prepared_round.plan_result);
        let first_verified_plan_profile = !loop_state
            .output_vars
            .contains_key("agent_loop.planner_budget_profile");
        let guard_profile = AgentLoopGuardPolicy::budget_profile_for_context(
            loop_state.execution_recipe,
            prepared_round.effective_output_contract.as_ref(),
        );
        let candidate_profile =
            budget_profile_for_prepared_round(state, loop_state, prepared_round);
        let current_profile = (!first_verified_plan_profile)
            .then(|| {
                loop_state
                    .task_budget_slice
                    .as_ref()
                    .map(|slice| slice.profile)
            })
            .flatten();
        let (profile, profile_changed) =
            select_round_task_budget_profile(current_profile, candidate_profile);
        *policy = policy.adjusted_for_task_budget_profile(profile);
        clamp_child_loop_guard_policy(task, policy);
        apply_task_budget_profile(loop_state, task_budget_policy, profile);
        loop_state.output_vars.insert(
            "agent_loop.planner_budget_profile".to_string(),
            profile.as_str().to_string(),
        );
        if profile_changed {
            info!(
            "loop_planner_budget_profile task_id={} profile={} candidate_profile={} max_actions_per_turn={} soft_slice_ms={} stagnation_tolerance={}",
            task.task_id,
            profile.as_str(),
            candidate_profile.as_str(),
            policy.max_actions_per_turn,
            loop_state
                .task_budget_slice
                .as_ref()
                .map(|slice| slice.soft_slice_ms)
                .unwrap_or_default(),
            loop_state
                .task_budget_slice
                .as_ref()
                .map(|slice| slice.stagnation_tolerance)
                .unwrap_or_default()
        );
            info!(
                task_id = task.task_id,
                guard_profile = guard_profile.as_str(),
                task_budget_profile = profile.as_str(),
                task_budget_candidate_profile = candidate_profile.as_str(),
                "loop_structured_budget_profile_selected"
            );
        }
        if let Some(output_contract) = prepared_round.effective_output_contract.as_ref() {
            loop_state.output_contract = Some(output_contract.clone());
            if let Some(final_answer_shape) =
                crate::evidence_policy::final_answer_shape_for_output_contract(output_contract)
            {
                loop_state.output_vars.insert(
                    "agent_loop.final_answer_shape".to_string(),
                    final_answer_shape.as_str().to_string(),
                );
                loop_state.output_vars.insert(
                    "agent_loop.final_answer_shape_class".to_string(),
                    final_answer_shape.class().as_str().to_string(),
                );
            }
        }

        Ok(())
    }
}
#[path = "round_adapter_dispatch.rs"]
mod dispatch;

#[cfg(test)]
#[path = "round_adapter_tests.rs"]
mod round_adapter_tests;
