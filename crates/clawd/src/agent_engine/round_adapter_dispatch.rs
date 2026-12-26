use super::*;

impl agent_sdk::Tools for ServiceRound<'_> {
    fn admit(
        &mut self,
        loop_state: &mut LoopState,
        prepared_round: &Self::Plan,
    ) -> Result<agent_sdk::Admission<RoundOutcome>, agent_sdk::Failure<String>> {
        let (state, task) = (self.state, self.task);
        if plan_verifier_rejection_is_repairable(&prepared_round.verify_result) {
            crate::agent_engine::subagent_scope_repair::remember_rejected_plan(
                state,
                loop_state,
                &prepared_round.plan_result,
            );
        }
        if let Some(outcome) = recover_plan_verifier_rejection(
            loop_state,
            &prepared_round.plan_result,
            &prepared_round.verify_result,
        ) {
            info!(
            "loop_round_eval task_id={} round={} executed_actions={} no_progress={} stop_signal={} next_goal_hint={}",
            task.task_id,
            loop_state.round_no,
            outcome.executed_actions,
            outcome.no_progress,
            outcome.stop_signal.as_deref().unwrap_or(""),
            outcome.next_goal_hint.as_deref().unwrap_or("")
        );
            return Ok(agent_sdk::Admission::Complete(outcome));
        }
        if let Some(outcome) = recover_run_cmd_confirmation_with_scoped_capability_replan(
            loop_state,
            &prepared_round.verify_result,
        ) {
            info!(
            "loop_round_eval task_id={} round={} executed_actions={} no_progress={} stop_signal={} next_goal_hint={}",
            task.task_id,
            loop_state.round_no,
            outcome.executed_actions,
            outcome.no_progress,
            outcome.stop_signal.as_deref().unwrap_or(""),
            outcome.next_goal_hint.as_deref().unwrap_or("")
        );
            return Ok(agent_sdk::Admission::Complete(outcome));
        }
        if verifier_confirmation_gate_requires_checkpoint(&prepared_round.verify_result) {
            let outcome = RoundOutcome {
                executed_actions: 0,
                had_error: false,
                stop_signal: Some("confirmation_required".to_string()),
                next_goal_hint: Some("await_explicit_confirmation".to_string()),
                no_progress: false,
            };
            info!(
            "loop_round_eval task_id={} round={} executed_actions=0 no_progress=false stop_signal=confirmation_required next_goal_hint=await_explicit_confirmation",
            task.task_id, loop_state.round_no
        );
            return Ok(agent_sdk::Admission::Complete(outcome));
        }
        if let Some(intent) =
            structured_respond_terminal_intent_from_plan(&prepared_round.plan_result)
                .filter(|intent| intent.terminal_intent == "clarify")
                .filter(|_| {
                    actions_allow_structured_respond_terminal_intent(&prepared_round.actions)
                })
                .or_else(|| {
                    structured_respond_terminal_intent_from_boundary_observation_clarify(
                        loop_state,
                        &prepared_round.actions,
                    )
                })
        {
            if let Some(outcome) = try_recover_inconsistent_boundary_clarify(
                loop_state,
                prepared_round.effective_output_contract.as_ref(),
                &intent,
            ) {
                info!(
                "loop_round_eval task_id={} round={} executed_actions={} no_progress={} stop_signal={} next_goal_hint={}",
                task.task_id,
                loop_state.round_no,
                outcome.executed_actions,
                outcome.no_progress,
                outcome.stop_signal.as_deref().unwrap_or(""),
                crate::truncate_for_log(outcome.next_goal_hint.as_deref().unwrap_or(""))
            );
                return Ok(agent_sdk::Admission::Complete(outcome));
            }
            let outcome = persist_structured_clarification(state, task, loop_state, &intent)
                .map_err(agent_sdk::Failure::State)?;
            info!(
            "loop_round_eval task_id={} round={} executed_actions={} no_progress={} stop_signal={} next_goal_hint={}",
            task.task_id,
            loop_state.round_no,
            outcome.executed_actions,
            outcome.no_progress,
            outcome.stop_signal.as_deref().unwrap_or(""),
            crate::truncate_for_log(outcome.next_goal_hint.as_deref().unwrap_or(""))
        );
            return Ok(agent_sdk::Admission::Complete(outcome));
        }
        let actions = &prepared_round.actions;
        if let Some(intent) = forced_boundary_observation_clarify_intent(loop_state, actions) {
            let outcome = persist_structured_clarification(state, task, loop_state, &intent)
                .map_err(agent_sdk::Failure::State)?;
            info!(
            "loop_round_eval task_id={} round={} executed_actions={} no_progress={} stop_signal={} next_goal_hint={}",
            task.task_id,
            loop_state.round_no,
            outcome.executed_actions,
            outcome.no_progress,
            outcome.stop_signal.as_deref().unwrap_or(""),
            crate::truncate_for_log(outcome.next_goal_hint.as_deref().unwrap_or(""))
        );
            return Ok(agent_sdk::Admission::Complete(outcome));
        }

        Ok(agent_sdk::Admission::Dispatch)
    }
    async fn dispatch(
        &mut self,
        loop_state: &mut LoopState,
        prepared_round: Self::Plan,
    ) -> Result<RoundOutcome, String> {
        let (state, task, goal, user_text, policy, agent_run_context, initial_plan) = (
            self.state,
            self.task,
            self.goal,
            self.user_text,
            &*self.policy,
            self.agent_run_context,
            self.initial_plan,
        );
        let actions = prepared_round.actions;
        loop_state.verified_action_window_active =
            prepared_round.verify_result.approved && !actions.is_empty();
        loop_state.active_verified_actions = actions.clone();
        loop_state.active_action_conversation_relations =
            prepared_round.action_conversation_relations.clone();
        let verified = &prepared_round.verify_result;
        let approved_continuation = if initial_plan.is_some()
            && loop_state.checkpoint_action_replay.is_some()
            && verified.approved
            && !verified.needs_confirmation
            && verified.mode == crate::verifier::VerifyMode::Enforce
            && verified.rewritten_steps.is_empty()
        {
            crate::agent_engine::action_batch_contract::approved_step_after_reads(
                state,
                &actions,
                &verified.approved_steps,
                &verified.permission_decision,
            )
        } else {
            None
        };
        let execute_result = execute_actions_once(
            state,
            task,
            goal,
            user_text,
            &actions,
            loop_state,
            policy,
            agent_run_context,
            approved_continuation,
        )
        .await;
        loop_state.verified_action_window_active = false;
        loop_state.active_verified_actions.clear();
        loop_state.active_action_conversation_relations.clear();
        let mut outcome = execute_result?;
        if outcome.stop_signal.is_none() {
            if let Some(stop_signal) = terminal_user_answer_stop_signal(loop_state) {
                outcome.stop_signal = Some(stop_signal.to_string());
            }
        }
        if outcome.stop_signal.is_none() && coding_workflow_ready_for_model_finalization(loop_state)
        {
            outcome.stop_signal = Some("verified_workflow_ready_for_synthesis".to_string());
        }
        if outcome.stop_signal.is_none()
            && should_stop_for_observed_finalize(agent_run_context, loop_state, &actions)
        {
            outcome.stop_signal = Some("observed_output_ready".to_string());
        }
        if outcome.stop_signal.is_none() {
            let output_contract = loop_state.output_contract.clone().or_else(|| {
                agent_run_context
                    .and_then(|ctx| ctx.output_contract())
                    .cloned()
            });
            if output_contract.as_ref().is_some_and(|contract| {
                crate::finalize::record_strict_capability_projection_issue(contract, loop_state)
            }) {
                outcome.next_goal_hint = Some("resolve_generic_projection_issue".to_string());
                outcome.no_progress = false;
            }
        }
        let observation_round_requires_planner = prepared_round
            .effective_output_contract
            .as_ref()
            .map_or_else(
                || planner_owned_observation_round_should_continue(loop_state, &actions),
                |contract| observe_only_round_should_continue(contract, loop_state, &actions),
            );
        let action_result_requires_planner =
            action_result_boundary_requires_planner(loop_state, &outcome);
        if action_result_requires_planner
            || (outcome.stop_signal.is_none() && observation_round_requires_planner)
        {
            loop_state.output_vars.insert(
                "agent_loop.action_result_continue".to_string(),
                "true".to_string(),
            );
            outcome.stop_signal = Some("action_result_continue_round".to_string());
        }
        info!(
        "loop_round_eval task_id={} round={} executed_actions={} no_progress={} stop_signal={} next_goal_hint={}",
        task.task_id,
        loop_state.round_no,
        outcome.executed_actions,
        outcome.no_progress,
        outcome.stop_signal.as_deref().unwrap_or(""),
        crate::truncate_for_log(outcome.next_goal_hint.as_deref().unwrap_or(""))
    );
        Ok(outcome)
    }
}
