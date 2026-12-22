use super::*;
#[test]
fn negative_feedback_is_scoped_revision_bound_and_expires() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE memory_retrieval_feedback(principal_id,memory_id,expected_revision,feedback_kind,created_at_ts);
 CREATE TABLE memory_facts(principal_id,memory_id,id,row_revision);
 CREATE TABLE memories(principal_id,memory_id,id,row_revision);
 CREATE TABLE user_preferences(principal_id,memory_id,pref_key,row_revision,scope_kind,scope_ref);
 CREATE TABLE memory_retrieval_index(id,principal_id,source_ref,source_kind,source_memory_id,source_pref_key,scope_kind,scope_ref);
 INSERT INTO memory_facts VALUES('owner','m',3,2);
 INSERT INTO memory_retrieval_index VALUES(7,'owner','memory_fact:3','memory_fact',NULL,NULL,NULL,NULL),(8,'foreign','memory_fact:3','memory_fact',NULL,NULL,NULL,NULL);
 INSERT INTO memory_retrieval_feedback VALUES('owner','m',2,'irrelevant',100);").unwrap();
    assert_eq!(lowered_ids(&db, "owner", 101).unwrap(), HashSet::from([7]));
    assert!(lowered_ids(&db, "foreign", 101).unwrap().is_empty());
    assert!(lowered_ids(&db, "owner", 700000).unwrap().is_empty());
    db.execute("UPDATE memory_facts SET row_revision=3", [])
        .unwrap();
    assert!(lowered_ids(&db, "owner", 101).unwrap().is_empty());
}
#[test]
fn focused_pass_is_bounded_and_does_not_interpolate_operators() {
    assert_eq!(
        focus_query(
            &[
                "alpha".into(),
                "order".into(),
                "bad*".into(),
                "x\" OR".into()
            ],
            &[]
        )
        .as_deref(),
        Some("\"alpha\" AND \"order\"")
    );
    assert!(focus_query(&["alpha".into()], &[]).is_none());
}
#[test]
fn fact_validity_window_excludes_deleted_historical_and_future_projections() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE memory_facts(id,user_key,status,expires_at_ts,valid_from_ts,valid_to_ts,deleted_at_ts);
 CREATE TABLE memory_retrieval_index(source_kind,source_ref,user_key);
 INSERT INTO memory_facts VALUES(1,'a','active',NULL,NULL,NULL,NULL),(2,'a','active',NULL,4102444800,NULL,NULL),(3,'a','active',NULL,NULL,1,NULL),(4,'a','active',NULL,NULL,NULL,1);
 INSERT INTO memory_retrieval_index SELECT 'memory_fact','memory_fact:'||id,'a' FROM memory_facts;").unwrap();
    let filter = crate::memory::facts::current_fact_projection_sql(&db).unwrap();
    let n: i64 = db
        .query_row(
            &format!("SELECT count(*) FROM memory_retrieval_index i WHERE {filter}"),
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}
