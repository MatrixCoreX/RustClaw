use super::*;
use serde_json::json;

#[test]
fn bindings_are_read_from_completed_steps_and_forward_edges_are_invalid() {
    let mut definition: Definition = serde_json::from_value(json!({
        "name":"Find and package",
        "steps":[
            {"id":"find","name":"Find","capability":"artifact.search","args":{"kind":"video"}},
            {"id":"pack","name":"Package","capability":"artifact.bundle",
                "bindings":[{"arg":"artifact_refs","from_step":"find","pointer":"/data/output/data/artifact_refs"}]}
        ]
    })).unwrap();
    validate_shape(&definition).unwrap();
    let args = step_arguments(&definition.steps[1], |id| {
        assert_eq!(id, "find");
        Ok(json!({"data":{"output":{"data":{"artifact_refs":["one","two"]}}}}))
    })
    .unwrap();
    assert_eq!(args, json!({"artifact_refs":["one","two"]}));
    assert_eq!(
        step_arguments(&definition.steps[1], |_| Ok(json!({})))
            .unwrap_err()
            .0,
        "workflow_step_input_missing"
    );
    definition.steps.swap(0, 1);
    assert_eq!(
        validate_shape(&definition).unwrap_err().0,
        "workflow_step_invalid"
    );
}
