import json
import pathlib
import subprocess
import sys
import tempfile
import time
import tomllib
import unittest
from unittest.mock import Mock, patch
from urllib.error import HTTPError

PACKAGE = pathlib.Path(__file__).resolve().parents[1]
ROOT = PACKAGE.parents[1]
sys.path.insert(0, str(PACKAGE / "src"))

from main import Failure, NoRedirect, handle, provider_request
from operations import OPERATIONS

DEDUP = "0b215390-8290-413a-8a5d-5cfe612856d1"


class FeishuOfficeTests(unittest.TestCase):
    def setUp(self):
        self.connections = {
            "work": {
                "identity": "tenant", "owner_user_id": 7, "app_id": "cli_fixture",
                "app_secret": "fixture-secret", "actions": list(OPERATIONS),
                "helpdesk_id": "123", "helpdesk_token": "fixture-helpdesk",
            },
            "mail": {
                "identity": "user", "owner_user_id": 7, "expires_at": int(time.time()) + 600,
                "access_token": "fixture-user", "actions": list(OPERATIONS),
            },
            "project": {
                "identity": "project", "owner_user_id": 7, "plugin_id": "project-fixture",
                "plugin_secret": "project-secret", "project_user_key": "operator",
                "projects": ["project_fixture"], "actions": list(OPERATIONS),
            },
        }
        self.provider = Mock(side_effect=self.provider_response)

    def provider_response(self, method, path, **kwargs):
        if path == "/auth/v3/tenant_access_token/internal":
            return {"code": 0, "tenant_access_token": "fixture-tenant"}
        if path == "/open_api/authen/plugin_token":
            return {"error": {"code": 0}, "data": {"token": "fixture-project"}}
        return {"code": 0, "data": {"value": "fixture-output"}}

    def call(self, action, *, connection="work", role="admin", channel="ui", owner=7, locations=None, **args):
        request = {
            "request_id": "test", "user_id": owner, "chat_id": 123,
            "context": {"auth_role": role, "channel": channel, **(locations or {})},
            "args": {"action": action, "connection": connection, **args},
        }
        return handle(request, self.provider, json.dumps(self.connections))

    def test_connection_ownership_role_and_operation_are_enforced_before_network(self):
        for switches, code in [
            ({"role": "user"}, "admin_required"),
            ({"owner": 8}, "connection_unavailable"),
            ({"channel": "feishu"}, "connection_channel_denied"),
        ]:
            self.assertEqual(
                self.call("read_document", resource={"document_id": "doc_fixture"}, **switches)["extra"]["error_code"], code
            )
        self.connections["work"]["actions"] = []
        self.assertEqual(
            self.call("read_document", resource={"document_id": "doc_fixture"})["extra"]["error_code"],
            "operation_not_granted",
        )
        self.provider.assert_not_called()

    def test_document_query_stays_on_the_verified_openapi_path(self):
        response = self.call("read_document", resource={"document_id": "doc_fixture"}, query={"lang": 0})
        self.assertEqual(response["extra"]["data"], {"value": "fixture-output"})
        self.provider.assert_called_with("GET", "/docx/v1/documents/doc_fixture/raw_content",
                                         query={"lang": 0}, data=None, token="fixture-tenant")
        for harmful in ("https://elsewhere.invalid", "../folder", "doc%2Fprivate", "doc?key=foo"):
            response = self.call("read_document", resource={"document_id": harmful})
            self.assertEqual(response["extra"]["error_code"], "invalid_resource")

    def test_meeting_drafts_verify_the_live_actor_and_retain_only_explicit_quotes(self):
        identity = {"tenant_key": "tenant_fixture", "actor_open_id": "ou_fixture", "app_id": "cli_fixture"}
        self.connections["mail"].update(identity)
        args = {"connection": "mail", "resource": {"minute_token": "obcn_fixture"},
                "data": {"tenant_key":"tenant_fixture","owner_open_id":"ou_fixture","app_id":"cli_fixture"}}

        def office(method, path, **kwargs):
            self.assertEqual(method, "GET")
            self.assertEqual(kwargs["token"], "fixture-user")
            if path == "/authen/v1/user_info":
                return {"data": {"tenant_key":"tenant_fixture","open_id":"ou_fixture"}}
            self.assertEqual(path, "/minutes/v1/minutes/obcn_fixture/transcript")
            self.assertEqual(kwargs["query"], {"file_format":"txt"})
            return {"data": {"transcript": (
                "开场发言。\n"
                "待办：小周周五前整理供应商清单。\n"
                "待办：小周周五前整理供应商清单。\n"
                "Action item: Review the test report tomorrow.\n"
                "The meeting discussed a potential handoff."
            )}}

        self.provider.side_effect = office
        result = self.call("preview_minutes_followups", **args)
        self.assertEqual(result["status"], "ok")
        self.assertEqual(result["extra"]["data"]["drafts"], [
            {"summary":"小周周五前整理供应商清单。","source_quote":"待办：小周周五前整理供应商清单。"},
            {"summary":"Review the test report tomorrow.","source_quote":"Action item: Review the test report tomorrow."},
        ])
        self.assertEqual(self.provider.call_count, 2)

        self.provider.reset_mock()
        args["data"]["tenant_key"] = "other_tenant"
        self.assertEqual(self.call("preview_minutes_followups", **args)["extra"]["error_code"], "meeting_followup_grant_mismatch")
        self.provider.assert_not_called()

        args["data"]["tenant_key"] = "tenant_fixture"
        self.provider.side_effect = None
        self.provider.return_value = {"data": {"tenant_key":"other_tenant","open_id":"ou_fixture"}}
        result = self.call("preview_minutes_followups", **args)
        self.assertEqual(result["extra"]["error_code"], "user_authorization_identity_mismatch")
        self.provider.assert_called_once_with("GET", "/authen/v1/user_info", token="fixture-user")

    def test_approval_rejection_binds_the_configured_actor_and_definition(self):
        self.connections["work"].update(approval_actor_open_id="ou_fixture", approval_codes=["allowed_definition"])
        payload = {"approval_code":"ungranted", "instance_code":"instance", "task_id":"task"}
        self.assertEqual(self.call("reject_approval_task", data=payload)["extra"]["error_code"], "operation_not_granted")
        self.provider.assert_not_called()
        payload.update(approval_code="allowed_definition", comment="Needs the original invoice")
        self.assertEqual(self.call("reject_approval_task", data=payload)["status"], "ok")
        self.provider.assert_called_with("POST", "/approval/v4/tasks/reject",
            query={"user_id_type":"open_id"}, token="fixture-tenant",
            data={**payload, "user_id":"ou_fixture"})

    def test_minutes_subscription_only_changes_the_confirmed_users_minutes_event(self):
        self.connections["mail"].update(tenant_key="tenant_fixture", actor_open_id="ou_fixture", app_id="cli_fixture")
        data = {"tenant_key":"tenant_fixture","owner_open_id":"ou_fixture","app_id":"cli_fixture"}

        def office(method, path, **kwargs):
            if path == "/authen/v1/user_info":
                return {"data": {"tenant_key":"tenant_fixture","open_id":"ou_fixture"}}
            return {"data": {}}

        self.provider.side_effect = office
        for action, endpoint in [
            ("subscribe_minutes_events", "subscription"),
            ("unsubscribe_minutes_events", "unsubscription"),
        ]:
            self.assertEqual(self.call(action, connection="mail", data=data)["status"], "ok")
            self.provider.assert_called_with("POST", f"/minutes/v1/minutes/{endpoint}", query={},
                token="fixture-user", data={"event_type":"minutes.minute.generated_v1"})
        self.provider.reset_mock()
        denied = self.call("subscribe_minutes_events", connection="mail", data={**data, "event_type":"im.message.receive_v1"})
        self.assertEqual(denied["extra"]["error_code"], "invalid_parameters")
        self.provider.assert_not_called()

    def test_base_record_requires_idempotency_key_and_reuses_it_for_replay(self):
        args = {"resource": {"app_token": "base_fixture", "table_id": "tbl_fixture"},
                "data": {"fields": {"Headline": "Today"}}}
        self.assertEqual(self.call("create_base_record", **args)["extra"]["error_code"], "idempotency_key_required")
        self.provider.assert_not_called()
        self.assertEqual(self.call("create_base_record", idempotency_key=DEDUP, **args)["status"], "ok")
        first = self.provider.call_args
        self.assertEqual(first.kwargs["query"], {"client_token": DEDUP})
        self.assertEqual(self.call("create_base_record", idempotency_key=DEDUP, **args)["status"], "ok")
        self.assertEqual(self.provider.call_args, first)

    def test_provider_timeout_on_non_idempotent_create_reports_uncertain_result(self):
        def unavailable(method, path, **kwargs):
            if path.startswith("/auth/"):
                return self.provider_response(method, path)
            raise Failure("provider_unavailable", retryable=True)

        self.provider.side_effect = unavailable
        response = self.call("create_document", data={"title": "Today", "folder_token": "folder_fixture"})
        self.assertEqual(response["extra"]["error_code"], "write_outcome_unknown")
        self.assertFalse(response["extra"]["retryable"])
        self.assertEqual(self.provider.call_count, 2)

    def test_mail_requires_consenting_user_and_rejects_expired_access(self):
        args = {"resource": {"user_mailbox_id": "me", "message_id": "msg_fixture"}}
        self.assertEqual(self.call("get_mail", **args)["extra"]["error_code"], "identity_type_mismatch")
        self.connections["mail"]["expires_at"] = 1
        self.assertEqual(self.call("get_mail", connection="mail", **args)["extra"]["error_code"], "user_authorization_expired")
        self.provider.assert_not_called()
        self.connections["mail"]["expires_at"] = int(time.time()) + 600
        self.assertEqual(self.call("get_mail", connection="mail", **args)["status"], "ok")
        self.provider.assert_called_once_with("GET", "/mail/v1/user_mailboxes/me/messages/msg_fixture",
                                              query={}, data=None, token="fixture-user")

    def test_helpdesk_and_transcript_use_only_the_expected_provider_contract(self):
        self.assertEqual(self.call("get_helpdesk_ticket", resource={"ticket_id": "ticket_fixture"})["status"], "ok")
        self.assertEqual(self.provider.call_args.kwargs["helpdesk"], "MTIzOmZpeHR1cmUtaGVscGRlc2s=")
        response = self.call("read_minutes_transcript", resource={"minute_token": "minute_fixture"})
        self.assertEqual(response["status"], "ok")
        self.assertEqual(self.provider.call_args.kwargs["query"], {"file_format": "txt"})
        self.assertIn("transcript", self.provider.call_args.kwargs)
        self.assertNotIn("helpdesk", self.provider.call_args.kwargs)

    def test_project_connection_is_limited_to_granted_spaces_and_dedicated_identity(self):
        self.assertEqual(self.call("get_contact", connection="project", resource={"user_id": "ou_test"})["extra"]["error_code"],
                         "identity_type_mismatch")
        args = {"resource": {"project_key": "ungranted", "work_item_type_key": "story"},
                "data": {"work_item_ids": [42]}}
        self.assertEqual(self.call("read_project_items", connection="project", **args)["extra"]["error_code"],
                         "operation_not_granted")
        self.provider.assert_not_called()
        args["resource"]["project_key"] = "project_fixture"
        self.assertEqual(self.call("read_project_items", connection="project", **args)["status"], "ok")
        self.provider.assert_called_with(
            "POST", "/open_api/project_fixture/work_item/story/query", query={},
            data={"work_item_ids": [42]}, token="fixture-project", project_user="operator",
        )

    def test_approval_person_and_scope_are_provisioned_by_the_host(self):
        data = {"approval_code": "definition", "instance_code": "instance", "task_id": "123"}
        self.assertEqual(self.call("approve_approval_task", data=data)["extra"]["error_code"],
                         "approval_actor_missing")
        self.provider.assert_not_called()
        self.connections["work"].update(approval_actor_open_id="ou_controller", approval_codes=["definition"])
        self.assertEqual(self.call("approve_approval_task", data={**data, "user_id": "ou_other"})["extra"]["error_code"],
                         "invalid_parameters")
        self.assertEqual(self.call("approve_approval_task", data={**data, "approval_code": "other"})["extra"]["error_code"],
                         "operation_not_granted")
        self.provider.assert_not_called()
        self.assertEqual(self.call("approve_approval_task", data=data)["status"], "ok")
        self.provider.assert_called_with(
            "POST", "/approval/v4/tasks/approve", query={"user_id_type": "open_id"},
            data={**data, "user_id": "ou_controller"}, token="fixture-tenant",
        )

    def test_recording_share_is_a_per_person_viewer_grant_and_can_be_revoked(self):
        self.connections["mail"]["recording_recipients"] = ["ou_allowed"]
        args = {"connection": "mail", "resource": {"meeting_id": "123"}}
        denied = self.call("set_recording_viewer", data={"open_id": "ou_outside", "allow": True}, **args)
        self.assertEqual(denied["extra"]["error_code"], "operation_not_granted")
        self.provider.assert_not_called()
        for allow in (True, False):
            with self.subTest(allow=allow):
                allowed = self.call("set_recording_viewer", data={"open_id": "ou_allowed", "allow": allow}, **args)
                self.assertEqual(allowed["status"], "ok")
                self.provider.assert_called_with(
                    "PATCH", "/vc/v1/meetings/123/recording/set_permission", query={"user_id_type": "open_id"},
                    data={"action_type": 0 if allow else 1, "permission_objects": [
                        {"id": "ou_allowed", "type": 1, "permission": 1},
                    ]},
                    token="fixture-user",
                )

    def test_user_grant_refresh_survives_restart_and_is_bound_to_the_exact_tenant(self):
        def oauth_response(method, path, **kwargs):
            if path == "/oauth/v3/token":
                return {"code": 0, "access_token": "updated-access", "refresh_token": "updated-refresh",
                        "expires_in": 1000, "refresh_token_expires_in": 1600}
            if path == "/authen/v1/user_info":
                return {"code": 0, "data": {"tenant_key": "tenant_a", "open_id": "ou_grantee"}}
            return self.provider_response(method, path, **kwargs)

        self.provider.side_effect = oauth_response
        self.connections["mail"].update(
            expires_at=1, app_id="cli_fixture", app_secret="fixture-oauth", refresh_token="seed-refresh",
            refresh_expires_at=int(time.time()) + 300, tenant_key="tenant_a", actor_open_id="ou_grantee",
        )
        with tempfile.TemporaryDirectory() as directory:
            context = {"skill_storage": {"storage_kind": "directory", "skill_name": "feishu_office",
                                         "directory_path": directory}}
            resource = {"user_mailbox_id": "me", "message_id": "message"}
            self.assertEqual(self.call("get_mail", connection="mail", resource=resource, locations=context)["status"], "ok")
            self.assertEqual(self.provider.call_args.kwargs["token"], "updated-access")
            self.assertEqual(self.call("get_mail", connection="mail", resource=resource, locations=context)["status"], "ok")
            calls = [call.args[1] for call in self.provider.call_args_list]
            self.assertEqual(calls.count("/oauth/v3/token"), 1)
            self.assertEqual(calls.count("/authen/v1/user_info"), 1)
            for path in pathlib.Path(directory).iterdir():
                self.assertEqual(path.stat().st_mode & 0o777, 0o600)
            self.connections["mail"]["tenant_key"] = "tenant_wrong"
            mismatch = self.call("get_mail", connection="mail", resource=resource, locations=context)
            self.assertEqual(mismatch["extra"]["error_code"], "user_authorization_identity_mismatch")
            self.assertEqual(self.provider.call_args.args[1], "/authen/v1/user_info")
            self.assertNotIn("updated-refresh", json.dumps(mismatch))

    def test_followups_verify_the_original_quote_and_reuse_the_provider_key(self):
        def meeting_response(method, path, **kwargs):
            if path == "/minutes/v1/minutes/minute_example/transcript":
                return {"code": 0, "data": {"transcript": "议题一：\n周五之前更新户外物料和报价。"}}
            return self.provider_response(method, path, **kwargs)

        self.provider.side_effect = meeting_response
        self.connections["mail"]["followup_assignees"] = ["ou_owner"]
        data = {"minute_token": "minute_example", "source_quote": "周五之前更新户外物料和报价。",
                "summary": "更新户外物料和报价", "assignee_open_id": "ou_owner"}
        bad = self.call("create_minutes_followup", connection="mail", data={**data, "source_quote": "周六之前更新户外物料和报价。"})
        self.assertEqual(bad["extra"]["error_code"], "minutes_source_quote_not_found")
        self.provider.assert_called_once()
        self.assertEqual(self.call("create_minutes_followup", connection="mail", data=data)["status"], "ok")
        request = self.provider.call_args
        self.assertEqual(request.args, ("POST", "/task/v2/tasks"))
        self.assertEqual(request.kwargs["data"]["members"], [{"id": "ou_owner", "type": "user", "role": "assignee"}])
        self.assertEqual(self.call("create_minutes_followup", connection="mail", data=data)["status"], "ok")
        self.assertEqual(self.provider.call_args, request)

    def test_department_rename_cannot_escape_the_host_resource_allowlist(self):
        self.connections["work"]["writable_department_ids"] = ["od-team"]
        denied = self.call("rename_department", resource={"department_id": "od-other"}, data={"name": "运营"})
        self.assertEqual(denied["extra"]["error_code"], "operation_not_granted")
        self.provider.assert_not_called()
        renamed = self.call("rename_department", resource={"department_id": "od-team"}, data={"name": "运营"})
        self.assertEqual(renamed["status"], "ok")
        self.provider.assert_called_with("PATCH", "/contact/v3/departments/od-team",
                                         query={"department_id_type": "open_department_id"},
                                         data={"name": "运营"}, token="fixture-tenant")

    def test_upload_confines_source_to_the_workspace_and_prepares_multipart(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            (root / "fixture.txt").write_text("report")
            (root / "alias.txt").symlink_to(root / "fixture.txt")
            locations = {"workspace_root": directory}
            for path in ("../fixture.txt", "alias.txt", str(root / "fixture.txt")):
                result = self.call("upload_drive_file", locations=locations, data={
                    "file_path": path, "parent_node": "folder_fixture",
                })
                self.assertEqual(result["extra"]["error_code"], "workspace_attachment_unavailable")
            self.provider.assert_not_called()
            response = self.call("upload_drive_file", locations=locations, data={
                "file_path": "fixture.txt", "parent_node": "folder_fixture",
            })
            self.assertEqual(response["status"], "ok")
            body, content_type = self.provider.call_args.kwargs["multipart"]
            self.assertTrue(content_type.startswith("multipart/form-data; boundary="))
            self.assertIn(b'filename="fixture.txt"', body)
            self.assertIn(b"report", body)

    def test_download_writes_only_a_host_artifact_and_never_returns_raw_bytes(self):
        def provider(method, path, **kwargs):
            if kwargs.get("binary"):
                return {"code": 0, "data": b"attachment contents"}
            return self.provider_response(method, path)
        self.provider.side_effect = provider
        with tempfile.TemporaryDirectory() as directory:
            response = self.call("download_drive_file", locations={"artifact_output_directory": directory},
                                 resource={"file_token": "feishu_demo"}, data={"file_name": "report.txt"})
            self.assertEqual(response["status"], "ok")
            artifact = response["extra"]["artifacts"][0]
            path = pathlib.Path(artifact["path"])
            self.assertEqual(path.parent, pathlib.Path(directory))
            self.assertEqual(path.read_bytes(), b"attachment contents")
            self.assertEqual(response["extra"]["data"], {"file_token": "feishu_demo"})
            self.assertEqual(len(list(path.parent.iterdir())), 1)

    def test_whiteboard_append_rejects_replace_and_sets_overwrite_false(self):
        resource = {"whiteboard_id": "whiteboard_fixture"}
        nodes = [{"type": "text_shape", "text": {"text": "Sample"}}]
        self.assertEqual(self.call("add_whiteboard_nodes", resource=resource, data={"nodes": nodes, "overwrite": True})
                         ["extra"]["error_code"], "invalid_parameters")
        self.provider.assert_not_called()
        self.assertEqual(self.call("add_whiteboard_nodes", resource=resource, data={"nodes": nodes})["status"], "ok")
        self.assertEqual(self.provider.call_args.kwargs["data"], {"nodes": nodes, "overwrite": False})

    def test_provider_redirect_rejects_and_hides_upstream_details(self):
        opener = Mock()
        opener.open.side_effect = HTTPError("https://open.feishu.cn", 302, "secret-provider-text", {}, None)
        with patch("main.build_opener", return_value=opener) as factory:
            with self.assertRaises(Failure) as response:
                provider_request("GET", "/docx/v1/documents/demo/raw_content", token="fixture")
        self.assertEqual(response.exception.code, "provider_redirect_rejected")
        self.assertIsInstance(factory.call_args.args[1], NoRedirect)

    def test_manifests_and_host_approval_match_the_implemented_operations(self):
        package = tomllib.loads((PACKAGE / "skill.toml").read_text())
        manifest = package["capability_request"]
        self.assertFalse(package["security"]["runtime_network"])
        self.assertTrue(manifest["permissions"]["network"])
        expected = {"capabilities", *OPERATIONS}
        self.assertEqual({cap["action"] for cap in manifest["capabilities"]}, expected)
        self.assertEqual(set(manifest["input_schema"]["properties"]["action"]["enum"]), expected)
        for path in ("configs/skills_registry.toml", "docker/config/skills_registry.toml"):
            registry = tomllib.loads((ROOT / path).read_text())
            entry = next(skill for skill in registry["skills"] if skill["name"] == "feishu_office")
            self.assertFalse(entry["enabled"])
            policies = {cap["action"]: cap for cap in entry["planner_capabilities"]}
            self.assertEqual(set(policies), expected)
            exempt = {rule["action"] for rule in entry["confirmation_exempt_when"]}
            for action, op in OPERATIONS.items():
                self.assertNotEqual(action in exempt, op.write)
                policy = policies[action]
                self.assertEqual(policy["requires_confirmation"], op.write)
                self.assertEqual(policy["external_publish"], op.write)
                if op.write or policy["effect"] == "mutate":
                    self.assertFalse(policy["idempotent"])
                    self.assertTrue(policy["once_per_task"])
                    self.assertEqual(policy["dedup_scope"], "args")
                if op.dedup and action != "create_minutes_followup":
                    self.assertIn("idempotency_key", policy["required"])

    def test_skill_smoke_uses_single_json_response_without_network_or_credentials(self):
        completed = subprocess.run(
            [sys.executable, "-B", str(PACKAGE / "src/main.py")],
            input='{"request_id":"probe","args":{"action":"capabilities"},"context":null,"user_id":1,"chat_id":1}\n',
            text=True, check=True, capture_output=True,
        )
        self.assertEqual(len(completed.stdout.splitlines()), 1)
        data = json.loads(completed.stdout)
        self.assertEqual(data["status"], "ok")
        self.assertEqual({item["action"] for item in data["extra"]["data"]}, set(OPERATIONS))


if __name__ == "__main__":
    unittest.main()
