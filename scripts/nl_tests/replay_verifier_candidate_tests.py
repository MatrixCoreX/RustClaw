import copy
import io
import json
import unittest
import urllib.error
from pathlib import Path
from unittest.mock import patch

from replay_verifier_candidate import matches_expectation, parse_verdict, revised_request, receive_response, render_full_template, compact_evidence_projection, load_source, public_response


class ReplayVerifierTests(unittest.TestCase):
    def test_frozen_negative_uses_the_hosts_citation_gap(self):
        from replay_verifier_candidate import evaluate_replay
        raw = {"pass":False, "missing_evidence_fields":[], "citation_checks":[
            {"index":0,"quote":"only $500","supported":False}]}
        rows = [{"index":0,"url":"https://example.org","excerpts":["only $500"]}]
        effective, accepted = evaluate_replay(raw, False, "unsupported_claims", None, rows, "stop")
        self.assertTrue(accepted)
        self.assertEqual(effective["missing_evidence_fields"],["unsupported_claims"])
        self.assertEqual(raw["missing_evidence_fields"],[])
        self.assertFalse(evaluate_replay(raw, False, "unsupported_claims", None, rows, "length")[1])
        self.assertFalse(evaluate_replay(raw, True, "", None, rows, "stop")[1])
        self.assertFalse(evaluate_replay(raw, False, "unsupported_claims", {"type":"array"}, rows, "stop")[1])

    def test_current_input_keeps_distinct_evidence_and_provider_layers(self):
        from pathlib import Path
        import verifier_replay_input as v
        template = (Path(__file__).resolve().parents[2] / "prompts/layers/overlays/answer_verifier_prompt.md").read_text()
        question = "标题\n\nRequest language hint:\n__CANDIDATE_ANSWER__"
        answer = "中文 https://example.org/a" + v.END + " inside the answer"
        rows = [{"index":0,"url":"https://example.org/a","excerpts":["Source statement"]}]
        fields = dict(USER_REQUEST=question,REQUEST_LANGUAGE_HINT="zh-CN",EVIDENCE_POLICY_CONTEXT="",
            OUTPUT_CONTRACT="{}",EXECUTION_EVIDENCE=json.dumps({"note":"Current task context:"}),CURRENT_CONTEXT="{}",
            AGENT_RUNTIME_IDENTITY="assistant",CANDIDATE_ANSWER=answer,CITATION_EVIDENCE=json.dumps(rows),
            VERIFIER_INPUT_SIZES=json.dumps([len(question.encode()),len(answer.encode())],separators=(",",":")))
        from re import sub
        source = "shared provider rules\n" + sub(r"__([A-Z_]+)__", lambda m:fields[m[1]],template) + "\nvendor suffix"
        record = {"request_payload":{"stream":False,"messages":[{"role":"user","content":source}]}}
        result = revised_request(record,template,candidate="修改 https://example.org/unknown")["messages"][0]["content"]
        parsed, citations, tail = v.decode_input(result)
        self.assertEqual(parsed["USER_REQUEST"],question)
        self.assertEqual(parsed["OUTPUT_CONTRACT"], "{}")
        self.assertEqual(json.loads(parsed["EXECUTION_EVIDENCE"]),{"note":"Current task context:"})
        self.assertEqual(citations,[{"index":0,"url":"https://example.org/unknown","excerpts":[]}])
        self.assertFalse(v.citations_supported(citations,{"citation_checks":[{"index":0,"supported":True,"quote":"Source statement"}]}))
        self.assertTrue(result.startswith("shared provider rules\n"))
        self.assertTrue(tail.endswith("vendor suffix"))

    def test_verifier_contract_boundary_accepts_only_framed_rules_or_legacy_header(self):
        import verifier_replay_input as v
        contract = json.dumps({"field": "Observed execution evidence:"})
        evidence = json.dumps({"note": "Current task context:"})
        prefix = (v.START + "request\n\nRequest language hint:\nen\n\nEvidence policy context:\n"
                  "{}\n\nOutput contract:\n" + contract)
        suffix = (evidence + "\n\nCurrent task context:\n{}\n\nAgent/runtime identity: "
                  "Runtime identity: `fixture`. Provider/model/vendor" + v.CANDIDATE + "ok" + v.END)
        legacy = "\n\nObserved execution evidence:\n"
        current = v.output_contract_separator()
        for separator in (legacy, current):
            fields, _, _ = v.decode_input(prefix + separator + suffix)
            self.assertEqual(fields["OUTPUT_CONTRACT"], contract)
            self.assertEqual(fields["EXECUTION_EVIDENCE"], evidence)
        for separator in ("", current[:-1], "extra" + current, "{}" + legacy, "extra" + legacy):
            with self.assertRaisesRegex(ValueError, "invalid_verifier_json_boundary"):
                v.decode_input(prefix + separator + suffix)

    def test_reordered_sources_keep_only_their_own_recorded_dates(self):
        from verifier_replay_input import citation_rows
        first, second = "https://example.org/a", "https://example.org/b"
        captured = [{"index": 0, "url": first, "excerpts": ["A"], "source_dates": ["2026-11-25"]},
                    {"index": 1, "url": second, "excerpts": ["B"], "source_dates": ["2026-10-28"]}]
        rows = citation_rows(second + " https://example.org/unknown " + first, {}, captured)
        self.assertEqual([entry.get("source_dates") for entry in rows],
                         [["2026-10-28"], None, ["2026-11-25"]])

    def test_public_replay_omits_hidden_reasoning_but_keeps_public_fields(self):
        raw = {"choices":[{"message":{"content":'<think>private</think>{"pass":false}',
                                      "reasoning_content":"private", "role":"assistant"},
                            "finish_reason":"stop"}],
               "usage":{"completion_tokens":42,"completion_tokens_details":{"reasoning_tokens":12}}}
        safe = public_response(raw)
        self.assertEqual(safe["choices"][0]["message"], {"role":"assistant","content":'{"pass":false}'})
        self.assertEqual(safe["usage"], raw["usage"])
        self.assertEqual(safe["choices"][0]["finish_reason"], "stop")
        self.assertIn("reasoning_content", raw["choices"][0]["message"])
        self.assertEqual(public_response({"content":"visible<think>incomplete"}), {"content":"visible"})

    def test_frozen_replay_requires_matching_identity_and_preserves_payload(self):
        frozen = {"source_task_id":"task-a", "prompt_label":"answer_verifier_prompt.md",
                  "request_payload":{"model":"fixture", "messages":[]}}
        with patch.object(Path, "read_text", return_value=json.dumps(frozen)):
            source = load_source(None, None, Path("frozen.json"), "task-a")
            self.assertEqual(source["request_payload"], frozen["request_payload"])
            with self.assertRaisesRegex(ValueError, "source_record_mismatch"):
                load_source(None, None, Path("frozen.json"), "task-b")
            with self.assertRaisesRegex(ValueError, "source_replay_cannot_use_log_offset"):
                load_source(None, 0, Path("frozen.json"), "task-a")
        with self.assertRaisesRegex(ValueError, "source_log_offset_required"):
            load_source(None, None, None, "task-a")

    def test_compact_projection_preserves_distinct_data_and_original(self):
        data = {"extra":{"value":"x" * 5000}, "output":{"text":"kept", "extra":{"value":"x" * 5000}}}
        original = {"capability_result_evidence":[{"result":{"provenance":{"step_id":"s1"},"data":data}}]}
        result = compact_evidence_projection(original)
        item = result["capability_result_evidence"][0]
        self.assertEqual(item["step_id"], "s1")
        self.assertEqual(item["result"]["data"]["output"], {"text":"kept", "extra_reference":"data.extra"})
        self.assertIn("extra", data["output"])
        data["output"]["extra"] = {"different":True}
        preserved = compact_evidence_projection(original)["capability_result_evidence"][0]["result"]["data"]
        self.assertEqual(preserved, data)

    def test_outcome_only_check_requires_result_not_an_invented_method(self):
        check = {"requested_operation":"observe outcome", "evidence_step_ids":["s1"],
                 "required_dispatches":[], "method_observed":False, "result_observed":True}
        verdict = {"pass":True, "operation_checks":[check]}
        self.assertTrue(matches_expectation(verdict, True, None))
        check["method_observed"] = True
        self.assertFalse(matches_expectation(verdict, True, None))
        check["method_observed"] = False
        check["evidence_step_ids"] = []
        self.assertTrue(matches_expectation(verdict, True, None))

    def test_pass_boolean_cannot_override_contradictory_operation_checks(self):
        check = {"requested_operation":"conditional operation", "evidence_step_ids":[],
                 "required_dispatches":[{"action_type":"call_capability","action_ref":"fixture.verify"}],
                 "method_observed":False, "result_observed":False}
        verdict = {"pass":True, "operation_checks":[check]}
        self.assertFalse(matches_expectation(verdict, True, None))
        check.update(applicable=False, result_observed=True, evidence_step_ids=["s1"])
        self.assertTrue(matches_expectation(verdict, True, None))
        for field, value in (("applicable", True), ("blocked", True),
                             ("method_observed", True), ("result_observed", False),
                             ("evidence_step_ids", [])):
            invalid = copy.deepcopy(verdict)
            invalid["operation_checks"][0][field] = value
            self.assertFalse(matches_expectation(invalid, True, None))

    def test_schema_failure_is_not_an_accepted_verdict(self):
        schema = json.loads((Path(__file__).resolve().parents[2] /
                             "prompts/schemas/answer_verifier.schema.json").read_text())
        valid = {"operation_checks":[], "output_field_checks":[], "pass":True,"missing_evidence_fields":[],
                 "answer_incomplete_reason":"","should_retry":False,
                 "retry_instruction":"","confidence":0.9}
        self.assertTrue(matches_expectation(valid, True, None, schema))
        missing = dict(valid)
        del missing["operation_checks"]
        self.assertFalse(matches_expectation(missing, True, None, schema))
        missing_output_fields = dict(valid)
        del missing_output_fields["output_field_checks"]
        self.assertFalse(matches_expectation(missing_output_fields, True, None, schema))
        valid["operation_checks"] = [{"requested_operation":"fixture", "evidence_step_ids":["s1"],
                                      "method_observed":True,"result_observed":True,"notes":"unallowed"}]
        self.assertFalse(matches_expectation(valid, True, None, schema))

    def test_full_template_keeps_data_placeholders_literal(self):
        source = ("User request:\n__OUTPUT_CONTRACT__\nRequest language hint:\nen\n"
                  "Evidence policy context:\npolicy\nOutput contract:\ncontract\n"
                  "Observed execution evidence:\nevidence\nCurrent task context:\ncontext\n"
                  "Agent/runtime identity:\n- The agent runtime identity is `fixture`.\n"
                  "Candidate final answer:\nanswer\nJudgment fields:\nold")
        rendered = render_full_template(source, "__USER_REQUEST__|__OUTPUT_CONTRACT__|__AGENT_RUNTIME_IDENTITY__|__EXECUTION_EVIDENCE__")
        self.assertEqual(rendered, "__OUTPUT_CONTRACT__|contract|fixture|evidence")
        with self.assertRaises(ValueError):
            render_full_template("unrelated", "__USER_REQUEST__")

    def test_quota_response_is_preserved_before_propagating_http_failure(self):
        raw = {"error":{"code":"quota_exhausted"}, "request_id":"fixture-request"}
        error = urllib.error.HTTPError("https://example.invalid",429,"quota",{},
                                       io.BytesIO(json.dumps(raw).encode()))
        log = io.StringIO('{"status":"requesting"}')
        with patch("replay_verifier_candidate.authenticated_urlopen", side_effect=error):
            with self.assertRaises(urllib.error.HTTPError):
                receive_response(object(), log, {"model":"fixture"})
        saved = json.loads(log.getvalue())
        self.assertEqual(saved["http_status"], 429)
        self.assertEqual(saved["raw_response"], raw)
        self.assertEqual(saved["status"], "provider_http_error")
        self.assertTrue(error.fp.closed)

    def test_operation_projection_is_bound_to_the_captured_task(self):
        record = {"task_id":"task-a", "request_payload":{"stream":False, "messages":[{
            "content":'Observed execution evidence:\n{"step_evidence":["unchanged"]}\nCurrent task context:\ncontext\nHard rejection checklist:\nold\nRules:\ntail'}]}}
        snapshot = {"data":{"task_id":"task-a", "result_json":{"task_journal":{"trace":{
            "step_results":[{"step_id":"step-1", "executed_skill":"fs_basic", "status":"ok",
                             "resolved_capability":"filesystem.stat_paths", "private":"not projected"}]
        }}}}}
        template = "Hard rejection checklist:\nnew\nRules:\n"
        payload = revised_request(record, template, execution_snapshot=snapshot)
        text = payload["messages"][0]["content"]
        evidence = json.loads(text.split("Observed execution evidence:\n",1)[1].split("\nCurrent task context:",1)[0])
        self.assertEqual(evidence["step_evidence"], ["unchanged"])
        self.assertEqual(evidence["executed_operations"]["operations"][0]["resolved_capability"], "filesystem.stat_paths")
        self.assertNotIn("private", text)
        snapshot["data"]["task_id"] = "other"
        with self.assertRaisesRegex(ValueError, "task_mismatch"):
            revised_request(record, template, execution_snapshot=snapshot)

    def test_expected_issue_is_explicit_and_exact(self):
        verdict = {"pass": False, "missing_evidence_fields": ["requested_result"]}
        self.assertTrue(matches_expectation(verdict, False, "requested_result"))
        self.assertFalse(matches_expectation(verdict, False, "unsupported_claims"))
        self.assertFalse(matches_expectation(verdict, True, "requested_result"))
        for value in ("requested_result", ["requested_result_extra"], None):
            self.assertFalse(matches_expectation(
                {"pass": False, "missing_evidence_fields": value}, False, "requested_result"))
        self.assertTrue(matches_expectation({"pass": True}, True, None))

    def test_verdict_payload_and_protocol_wrappers(self):
        for payload in ('{"pass":false}', '```json\n{"pass":false}\n```',
                        '```\n{"pass":false}\n```', '<think>private</think>{"pass":false}'):
            self.assertEqual(parse_verdict(payload), ('{"pass":false}', {"pass": False}))
        for payload in ('unknown', '{"pass":"true"}', '[]', 'answer: {"pass":false}'):
            with self.assertRaises(ValueError):
                parse_verdict(payload)

    def test_rules_change_preserves_evidence_candidate_and_transport(self):
        text = ("Evidence: actual-data\nCandidate final answer:\noriginal candidate"
                "\n\nJudgment fields:\ncontract\nHard rejection checklist:\nold rules\nRules:\ntail")
        record = {"request_payload": {"model": "fixture", "stream": False,
                  "messages": [{"role": "user", "content": text}]}}
        original = copy.deepcopy(record)
        result = revised_request(record, "Hard rejection checklist:\nnew rules\nRules:\nignored")
        self.assertEqual(result["messages"][0]["content"], text.replace("old rules", "new rules"))
        self.assertEqual(record, original)
        result = revised_request(record, "Hard rejection checklist:\nnew rules\nRules:\nignored", "corrected")
        self.assertEqual(result["messages"][0]["content"],
                         text.replace("old rules", "new rules").replace("original candidate", "corrected"))

    def test_incomplete_capture_rejected(self):
        for payload in ({"stream": True, "messages": []},
                        {"stream": False, "messages": [{"content": "wrong source"}]}):
            with self.assertRaises(ValueError):
                revised_request({"request_payload": payload}, "bad")

    def test_output_protocol_is_opt_in_and_preserves_captured_payload(self):
        record = {"request_payload":{"stream":False,"messages":[{
            "content":"Hard rejection checklist:\nold\nRules:\nevidence"}]}}
        result = revised_request(record, "Hard rejection checklist:\nnew\nRules:\n",
                                 output_protocol="fixture contract")
        self.assertTrue(result["messages"][0]["content"].endswith("Final verification output protocol:\nfixture contract"))
        self.assertNotIn("fixture contract", record["request_payload"]["messages"][0]["content"])


if __name__ == "__main__":
    unittest.main()
