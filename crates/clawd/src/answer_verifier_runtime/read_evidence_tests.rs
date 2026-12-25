use super::*;
#[test]
fn read_projection_requires_a_unique_exact_successful_observation() {
    let v = "X".repeat(1200);
    let s = json!({"status":"ok","step_id":"s","structured_output_projection":json!({"excerpt":v}).to_string()});
    let r = json!({"step_id":"s","evidence_id":"e","projection":"structured_result",
        "result":{"effect":"observe","status":"ok","provenance":{"step_id":"s"},"data":{"extra":{"excerpt":v,"path":"a"}}}});
    let mut steps = vec![s.clone()];
    reference_exact_projections(&mut steps, std::slice::from_ref(&r));
    assert_eq!(
        steps[0]["structured_output_reference"]["fields"],
        json!(["excerpt"])
    );
    for pointer in [
        "/result/status",
        "/result/effect",
        "/result/provenance/step_id",
        "/result/data/extra/excerpt",
        "/projection",
    ] {
        let mut other = r.clone();
        *other.pointer_mut(pointer).unwrap() = json!("different");
        let mut original = vec![s.clone()];
        reference_exact_projections(&mut original, &[other]);
        assert_eq!(original[0], s);
    }
    let mut original = vec![s.clone()];
    reference_exact_projections(&mut original, &[r.clone(), r]);
    assert_eq!(original[0], s);
}
