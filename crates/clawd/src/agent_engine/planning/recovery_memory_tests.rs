use super::*;
use crate::answer_verifier::AnswerVerificationOutcome;
use crate::executor::StepExecutionStatus;
use crate::task_journal::{
    evaluation::skill_scope, TaskJournal, TaskJournalFinalStatus, TaskJournalStepTrace,
};

fn fixture() -> (Connection, ClaimedTask, String) {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE auth_keys(user_key,principal_id,enabled);
    CREATE TABLE tasks(task_id,principal_id,user_key,channel,chat_id,user_id,external_user_id,external_chat_id,kind,status,created_at,payload_json,result_json);
    CREATE TABLE memory_runtime_settings(setting_key,use_mode,generate_mode,external_context_policy,managed_deny_use,managed_deny_generate,revision);
    INSERT INTO auth_keys VALUES('k','p',1);").unwrap();
    let settings =
        crate::memory::settings::resolve_memory_settings(&db, "p", Some("c"), true).unwrap();
    let mut journal = TaskJournal::for_task("old", "ask", "private input");
    journal.record_memory_trace(json!({"settings_snapshot":{"use_memory":true,"generate_memory":true,"policy_digest":settings.policy_digest}}));
    for (id, name, status) in [
        ("1", "fixture", StepExecutionStatus::Error),
        ("2", "other", StepExecutionStatus::Ok),
        ("3", "fixture", StepExecutionStatus::Ok),
    ] {
        journal.step_results.push(TaskJournalStepTrace::new(
            id,
            name,
            status,
            Some("private output".into()),
            None,
        ));
    }
    journal.record_final_answer("private answer");
    journal.record_answer_verification(AnswerVerificationOutcome::Passed(None), "private answer");
    journal.record_final_status(TaskJournalFinalStatus::Success);
    let result = journal.attach_to_result(json!({}));
    let payload = json!({"conversation_id":"c","agent_id":"a","workspace_id":"w"}).to_string();
    db.execute(
        "INSERT INTO tasks VALUES('old','p','k','ui',2,1,NULL,NULL,'ask','succeeded',100,?1,?2)",
        params![payload, result.to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO tasks VALUES('new','p','k','ui',2,1,NULL,NULL,'ask','running',120,?1,NULL)",
        [&payload],
    )
    .unwrap();
    let task = ClaimedTask {
        claim_attempt: 1,
        task_id: "new".into(),
        user_key: Some("k".into()),
        user_id: 1,
        chat_id: 2,
        channel: "ui".into(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".into(),
        payload_json: payload,
    };
    (db, task, skill_scope("fixture").unwrap())
}

#[test]
fn saved_recovery_is_advisory_and_fenced_by_ownership_conversation_and_policy() {
    let (db, mut task, scope) = fixture();
    let hint = recall(&db, &task, &scope, true, 130).unwrap().unwrap();
    assert_eq!(hint["with_intervening_steps"], 1);
    assert_eq!(hint["advisory_only"], true);
    assert!(!hint.to_string().contains("private"));
    assert!(recall(&db, &task, &scope, false, 130).unwrap().is_none());
    assert!(recall(&db, &task, &scope, true, 900000).unwrap().is_none());
    assert!(recall(&db, &task, "other", true, 130).unwrap().is_none());
    for update in [
        "UPDATE auth_keys SET enabled=0",
        "UPDATE tasks SET principal_id='other' WHERE task_id='old'",
        "UPDATE tasks SET external_chat_id='other' WHERE task_id='old'",
        "UPDATE tasks SET status='failed' WHERE task_id='old'",
        "UPDATE tasks SET payload_json=json_set(payload_json,'$.conversation_id','other') WHERE task_id='old'",
        "UPDATE tasks SET payload_json=json_set(payload_json,'$.workspace_id','other') WHERE task_id='old'",
        "UPDATE tasks SET payload_json=json_set(payload_json,'$.agent_id','other') WHERE task_id='old'",
        "UPDATE tasks SET payload_json=json_set(payload_json,'$.memory_mode','isolated') WHERE task_id='old'",
        "UPDATE tasks SET payload_json=json_set(payload_json,'$.task_role','subagent_child') WHERE task_id='old'",
        "UPDATE tasks SET result_json=json_set(result_json,'$.task_journal.summary.agent_evaluation.assessment','unverified') WHERE task_id='old'",
        "INSERT INTO memory_runtime_settings VALUES('admin:default','inherit','inherit','inherit',1,0,3)",
        "INSERT INTO memory_runtime_settings VALUES('admin:default','inherit','inherit','inherit',0,0,4)",
    ] {
        let (isolated,task,scope)=fixture();
        isolated.execute(update,[]).unwrap();
        assert!(recall(&isolated,&task,&scope,true,130).unwrap().is_none(),"{update}");
    }
    task.payload_json = json!({"conversation_id":"c","memory_mode":"isolated"}).to_string();
    assert!(recall(&db, &task, &scope, true, 130).unwrap().is_none());
}
