"""Execute a registered Feishu operation under a host-provisioned identity."""

import base64
import json
import os
import re
import sys
from string import Formatter
from urllib.error import HTTPError, URLError
from urllib.parse import quote, urlencode
from urllib.request import HTTPRedirectHandler, ProxyHandler, Request, build_opener
from uuid import NAMESPACE_URL, UUID, uuid5

from operations import OPERATIONS
from asset_files import DOWNLOAD, MAX_FILE_BYTES, UPLOAD, save_download, upload_form
from errors import Failure
from oauth_tokens import REFRESH_PATH, TOKEN, assert_provider_identity, user_token
from meeting_drafts import drafts_from_transcript, preview_text, validate_meeting_grant

SKILL = "feishu_office"
OPEN_API = "https://open.feishu.cn/open-apis"
PROJECT = "https://project.feishu.cn"
PROJECT_AUTH = "/open_api/authen/plugin_token"
MAX_REQUEST_BYTES = 256 * 1024
MAX_RESPONSE_BYTES = 256 * 1024
ID = re.compile(r"[A-Za-z0-9_-][A-Za-z0-9_:.@!-]{0,255}")
ARG_TYPES = {"str": str, "int": int, "bool": bool, "list": list, "object": dict}


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def provider_request(method, path, query=None, data=None, token=None, helpdesk=None,
                     transcript=False, project_user=None, multipart=None, binary=False):
    is_project = path.startswith("/open_api/")
    base = "https://accounts.feishu.cn" if path == REFRESH_PATH else PROJECT if is_project else OPEN_API
    url = base + path
    if query:
        query = {key: str(value).lower() if type(value) is bool else value for key, value in query.items()}
        url += "?" + urlencode(query, doseq=True)
    headers = {"Accept": "application/json", "Content-Type": "application/json"}
    if token:
        if is_project:
            headers["X-PLUGIN-TOKEN"] = token
            headers["X-USER-KEY"] = project_user
        else:
            headers["Authorization"] = "Bearer " + token
    if helpdesk:
        headers["X-Lark-Helpdesk-Authorization"] = helpdesk
    if multipart:
        body, headers["Content-Type"] = multipart
    else:
        body = None if data is None else json.dumps(data, ensure_ascii=False, allow_nan=False).encode()
    request = Request(url, data=body, headers=headers, method=method)
    response_limit = MAX_FILE_BYTES if binary else MAX_RESPONSE_BYTES
    try:
        with build_opener(ProxyHandler({}), NoRedirect()).open(request, timeout=8) as response:
            raw = response.read(response_limit + 1)
            content_type = response.headers.get_content_type()
            disposition = response.headers.get_content_disposition()
    except HTTPError as error:
        status = error.code
        error.close()
        if status in (401, 403):
            raise Failure("provider_authorization_required", provider_code=status) from None
        if 300 <= status < 400:
            raise Failure("provider_redirect_rejected", provider_code=status) from None
        if status == 429 or status >= 500:
            raise Failure("provider_unavailable", retryable=True, provider_code=status) from None
        raise Failure("provider_rejected", provider_code=status) from None
    except (URLError, OSError):
        raise Failure("provider_unavailable", retryable=True) from None
    if len(raw) > response_limit:
        raise Failure("provider_response_too_large")
    if binary and (disposition == "attachment" or content_type != "application/json"):
        return {"code": 0, "data": raw}
    if transcript and content_type in ("text/plain", "application/octet-stream"):
        try:
            return {"code": 0, "data": {"transcript": raw.decode("utf-8-sig")}}
        except UnicodeDecodeError:
            raise Failure("provider_response_invalid") from None
    try:
        envelope = json.loads(raw)
    except (ValueError, RecursionError):
        raise Failure("provider_response_invalid") from None
    if type(envelope) is not dict:
        raise Failure("provider_response_invalid")
    code = envelope.get("err_code" if is_project else "code")
    if path == PROJECT_AUTH:
        token_error = envelope.get("error")
        code = token_error.get("code") if isinstance(token_error, dict) else None
    if type(code) is not int:
        raise Failure("provider_response_invalid")
    if code != 0:
        raise Failure("provider_rejected", provider_code=code)
    return envelope


def connection_for(name, request, action, op, credentials):
    context = request.get("context")
    if not isinstance(context, dict) or context.get("auth_role") != "admin":
        raise Failure("admin_required")
    try:
        config = json.loads(credentials)
    except (ValueError, TypeError):
        raise Failure("connection_configuration_invalid") from None
    connection = config.get(name) if isinstance(config, dict) else None
    if not isinstance(connection, dict):
        raise Failure("connection_unavailable")
    owner = connection.get("owner_user_id")
    if type(owner) is not int or owner <= 0 or owner != request.get("user_id"):
        raise Failure("connection_unavailable")
    if context.get("channel") != "ui":
        raise Failure("connection_channel_denied")
    actions = connection.get("actions")
    if not isinstance(actions, list) or action not in actions:
        raise Failure("operation_not_granted")
    identity = connection.get("identity")
    if identity not in ("tenant", "user", "project") or (
        op.identity != identity and (op.identity != "either" or identity == "project")
    ):
        raise Failure("identity_type_mismatch")
    return connection


def connection_token(name, connection, context, provider):
    if connection["identity"] == "user":
        token = user_token(name, connection, context, provider)
    elif connection["identity"] == "project":
        plugin_id = connection.get("plugin_id")
        plugin_secret = connection.get("plugin_secret")
        if (not isinstance(plugin_id, str) or not ID.fullmatch(plugin_id)
                or not isinstance(plugin_secret, str) or not TOKEN.fullmatch(plugin_secret)):
            raise Failure("connection_configuration_invalid")
        data = provider("POST", PROJECT_AUTH, data={
            "plugin_id": plugin_id, "plugin_secret": plugin_secret, "type": 0,
        }).get("data")
        token = data.get("token") if isinstance(data, dict) else None
    else:
        app_id = connection.get("app_id")
        app_secret = connection.get("app_secret")
        if not isinstance(app_id, str) or not ID.fullmatch(app_id) or not app_id.startswith("cli_"):
            raise Failure("connection_configuration_invalid")
        if not isinstance(app_secret, str) or not TOKEN.fullmatch(app_secret):
            raise Failure("connection_configuration_invalid")
        token = provider("POST", "/auth/v3/tenant_access_token/internal", data={
            "app_id": app_id, "app_secret": app_secret,
        }).get("tenant_access_token")
    if not isinstance(token, str) or not TOKEN.fullmatch(token):
        raise Failure("provider_authorization_required")
    return token


def helpdesk_header(connection):
    identifier, secret = connection.get("helpdesk_id"), connection.get("helpdesk_token")
    if (not isinstance(identifier, str) or not identifier.isascii() or not identifier.isdecimal()
            or not isinstance(secret, str) or not TOKEN.fullmatch(secret)):
        raise Failure("helpdesk_authorization_required")
    return base64.b64encode(f"{identifier}:{secret}".encode()).decode("ascii")


def bind_approval_actor(action, connection, query, data):
    actor = connection.get("approval_actor_open_id")
    definitions = connection.get("approval_codes")
    if not isinstance(actor, str) or not actor.startswith("ou_") or not ID.fullmatch(actor):
        raise Failure("approval_actor_missing")
    if not isinstance(definitions, list) or data["approval_code"] not in definitions:
        raise Failure("operation_not_granted")
    if action == "create_approval":
        data["open_id"] = actor
        data["form"] = json.dumps(data["form"], ensure_ascii=False, separators=(",", ":"))
    else:
        data["user_id"] = actor
        query["user_id_type"] = "open_id"


def fields(spec, values):
    descriptors = {}
    for token in spec.split():
        name, kind = token.lstrip("!").split(":")
        descriptors[name] = (ARG_TYPES[kind], token.startswith("!"))
    if type(values) is not dict or values.keys() - descriptors.keys():
        raise Failure("invalid_parameters")
    for key, (kind, required) in descriptors.items():
        if key not in values and not required:
            continue
        if type(values.get(key)) is not kind or (kind is str and not values[key].strip()):
            raise Failure("invalid_parameters")
    if "page_size" in values and not 1 <= values["page_size"] <= 50:
        raise Failure("invalid_parameters")
    return dict(values)


def validate_operation(action, resource, query, data):
    if action == "share_drive_file" and (
        data["member_type"] != "openid" or not data["member_id"].startswith("ou_")
        or data["perm"] not in ("view", "edit")
    ):
        raise Failure("invalid_parameters")
    if action == "add_chat_members" and (
        query["member_id_type"] != "open_id" or not 1 <= len(data["id_list"]) <= 20
        or not all(isinstance(user, str) and user.startswith("ou_") and ID.fullmatch(user) for user in data["id_list"])
    ):
        raise Failure("invalid_parameters")
    if action == "query_freebusy" and ("user_id" in data) == ("room_id" in data):
        raise Failure("invalid_parameters")
    if action == "write_sheet_cells":
        value_range = data["valueRange"]
        values = value_range.get("values")
        cell_range = value_range.get("range")
        if (value_range.keys() != {"range", "values"} or not isinstance(cell_range, str)
                or not ID.fullmatch(cell_range) or not isinstance(values, list) or not values
                or not all(isinstance(row, list) and 0 < len(row) <= 100 for row in values)
                or len(values) > 100):
            raise Failure("invalid_parameters")
    if action in ("create_mail_draft", "get_mail", "send_mail_draft") and resource["user_mailbox_id"] != "me":
        raise Failure("invalid_parameters")
    if action in ("search_employees", "get_okrs", "query_attendance"):
        target = data.get("employment_id_list", data.get("user_ids", query.get("okr_ids")))
        if not 1 <= len(target) <= 20 or not all(isinstance(value, str) and ID.fullmatch(value) for value in target):
            raise Failure("invalid_parameters")
    if action == "list_audit_events" and not 0 < query["latest"] - query["oldest"] <= 86400:
        raise Failure("invalid_parameters")
    if action == "set_base_workflow_state" and data["status"] not in ("Enable", "Disable"):
        raise Failure("invalid_parameters")
    if action == "add_whiteboard_nodes":
        if not 1 <= len(data["nodes"]) <= 100 or not all(
            isinstance(node, dict) and node.get("type") for node in data["nodes"]
        ):
            raise Failure("invalid_parameters")
        data["overwrite"] = False
    if action == "start_recording" and not -12 <= data.get("timezone", 0) <= 12:
        raise Failure("invalid_parameters")
    if action == "read_project_items" and (
        not 1 <= len(data["work_item_ids"]) <= 20
        or not all(type(item) is int and 0 < item < 2**63 for item in data["work_item_ids"])
    ):
        raise Failure("invalid_parameters")


def checked_request(action, op, args):
    resource = args.get("resource", {})
    placeholders = {name for _, name, _, _ in Formatter().parse(op.path) if name}
    if type(resource) is not dict or resource.keys() != placeholders or not all(
        isinstance(value, str) and ID.fullmatch(value) and ".." not in value for value in resource.values()
    ):
        raise Failure("invalid_resource")
    path = op.path.format(**{key: quote(value, safe="") for key, value in resource.items()})
    query = fields(op.query, args.get("query", {}))
    data = fields(op.data, args.get("data", {}))
    validate_operation(action, resource, query, data)
    if op.dedup and action != "create_minutes_followup":
        try:
            stable_key = str(UUID(args.get("idempotency_key", "")))
        except (ValueError, AttributeError, TypeError):
            raise Failure("idempotency_key_required") from None
        scope, field = op.dedup.split(".")
        (query if scope == "query" else data)[field] = stable_key
    elif "idempotency_key" in args:
        raise Failure("invalid_parameters")
    return path, query, data


def restricted_target(value, prefix, allowed):
    if not value.startswith(prefix) or len(value) <= len(prefix) or not ID.fullmatch(value):
        raise Failure("invalid_parameters")
    if not isinstance(allowed, list) or value not in allowed:
        raise Failure("operation_not_granted")


def prepare_scoped_write(action, connection, resource, query, data):
    if action == "set_recording_viewer":
        open_id = data["open_id"]
        restricted_target(open_id, "ou_", connection.get("recording_recipients"))
        query["user_id_type"] = "open_id"
        return {
            "action_type": 0 if data["allow"] else 1,
            "permission_objects": [{"id": open_id, "type": 1, "permission": 1}],
        }
    if action == "rename_department":
        restricted_target(resource["department_id"], "od-", connection.get("writable_department_ids"))
        if len(data["name"]) > 64 or any(ord(character) < 32 for character in data["name"]):
            raise Failure("invalid_parameters")
        query["department_id_type"] = "open_department_id"
    if action == "create_minutes_followup":
        if (not ID.fullmatch(data["minute_token"]) or ".." in data["minute_token"]
                or not 12 <= len(data["source_quote"].strip()) <= 300
                or len(data["summary"].strip()) > 200):
            raise Failure("invalid_parameters")
        if assignee := data.get("assignee_open_id"):
            restricted_target(assignee, "ou_", connection.get("followup_assignees"))
    return data


def followup_payload(data, provider, token):
    minute_token = data["minute_token"]
    quote_text = " ".join(data["source_quote"].split())
    summary = data["summary"].strip()
    transcript = provider(
        "GET", f"/minutes/v1/minutes/{quote(minute_token, safe='')}/transcript",
        query={"file_format": "txt"}, token=token, transcript=True,
    ).get("data")
    source = transcript.get("transcript") if isinstance(transcript, dict) else None
    if not isinstance(source, str) or quote_text not in " ".join(source.split()):
        raise Failure("minutes_source_quote_not_found")
    assignee = data.get("assignee_open_id")
    source_key = json.dumps([minute_token, quote_text, summary, assignee], ensure_ascii=False, separators=(",", ":"))
    payload = {
        "summary": summary,
        "description": f"飞书妙记 {minute_token}\n原文：{quote_text}",
        "client_token": str(uuid5(NAMESPACE_URL, "feishu:minutes-followup:v1:" + source_key)),
    }
    if assignee:
        payload["members"] = [{"id": assignee, "type": "user", "role": "assignee"}]
    return payload


def result(request_id, action, *, data=None, error=None, artifact=None, text="飞书操作成功。"):
    status = "error" if error else "ok"
    response = {"schema_version": 1, "source_skill": SKILL, "status": status, "action": action}
    if error:
        response.update(error_code=error.code, message_key=f"skill.{SKILL}.{error.code}", retryable=error.retryable)
        if error.provider_code is not None:
            response["provider_code"] = error.provider_code
    else:
        response["data"] = data
        if artifact:
            response["artifacts"] = [artifact]
    return {
        "request_id": request_id, "status": status,
        "text": "" if error else text,
        "error_text": f"飞书操作失败（{error.code}）。" if error else None,
        "extra": response,
    }


def handle(request, provider=provider_request, credentials=None):
    request_id = request.get("request_id", "") if isinstance(request, dict) else ""
    if not isinstance(request_id, str):
        request_id = ""
    args = request.get("args") if isinstance(request, dict) else None
    action = args.get("action") if isinstance(args, dict) else None
    if action == "capabilities" and args.keys() == {"action"}:
        listing = [{"action": key, "identity": item.identity, "write": item.write}
                   for key, item in OPERATIONS.items()]
        return result(request_id, action, data=listing)
    try:
        if (type(args) is not dict or not isinstance(action, str) or action not in OPERATIONS
                or args.keys() - {"action", "connection", "resource", "query", "data", "idempotency_key"}):
            raise Failure("invalid_operation")
        name = args.get("connection")
        if not isinstance(name, str) or not ID.fullmatch(name):
            raise Failure("connection_unavailable")
        op = OPERATIONS[action]
        path, query, data = checked_request(action, op, args)
        connection = connection_for(name, request, action, op, credentials)
        minutes_subscription = action in ("subscribe_minutes_events", "unsubscribe_minutes_events")
        verify_minutes_identity = minutes_subscription or action == "preview_minutes_followups"
        if verify_minutes_identity:
            validate_meeting_grant(connection, data)
        data = prepare_scoped_write(action, connection, args.get("resource", {}), query, data)
        options = {}
        if op.identity == "project":
            project_user = connection.get("project_user_key")
            if not isinstance(project_user, str) or not ID.fullmatch(project_user):
                raise Failure("connection_configuration_invalid")
            projects = connection.get("projects")
            if not isinstance(projects, list) or args["resource"]["project_key"] not in projects:
                raise Failure("operation_not_granted")
            options["project_user"] = project_user
        if action in ("create_approval", "approve_approval_task", "reject_approval_task"):
            bind_approval_actor(action, connection, query, data)
        if path.startswith("/helpdesk/v1/"):
            options["helpdesk"] = helpdesk_header(connection)
        if action in ("read_minutes_transcript", "preview_minutes_followups"):
            options["transcript"] = True
            query["file_format"] = "txt"
        try:
            if action in UPLOAD:
                options["multipart"] = upload_form(action, request["context"], data)
            if action in DOWNLOAD:
                options["binary"] = True
        except (ValueError, OSError):
            raise Failure("workspace_attachment_unavailable") from None
        token = connection_token(name, connection, request["context"], provider)
        if verify_minutes_identity:
            assert_provider_identity(connection, token, provider)
        if minutes_subscription:
            data = {"event_type": "minutes.minute.generated_v1"}
        if action == "create_minutes_followup":
            data = followup_payload(data, provider, token)
        try:
            envelope = provider(
                op.method, path, query=query, data=data if op.method != "GET" else None, token=token, **options,
            )
        except Failure as error:
            if op.write and not op.dedup and (error.retryable or error.code.startswith("provider_response_")):
                raise Failure("write_outcome_unknown", provider_code=error.provider_code) from None
            raise
        value = envelope.get("data")
        if action == "preview_minutes_followups":
            drafts = drafts_from_transcript(value)
            return result(request_id, action,
                          data={"minute_token": args["resource"]["minute_token"], "drafts": drafts},
                          text=preview_text(drafts))
        if action in DOWNLOAD:
            try:
                artifact = save_download(request["context"], data, value)
            except (ValueError, OSError):
                raise Failure("artifact_save_failed") from None
            return result(request_id, action, data={"file_token": args["resource"]["file_token"]}, artifact=artifact)
        return result(request_id, action, data=value)
    except Failure as error:
        return result(request_id, action if isinstance(action, str) else None, error=error)


def main():
    try:
        raw = sys.stdin.buffer.readline(MAX_REQUEST_BYTES + 1)
        if len(raw) > MAX_REQUEST_BYTES:
            raise ValueError()
        request = json.loads(raw)
        json.dumps(request, allow_nan=False)
        response = handle(request, credentials=os.environ.get("FEISHU_OFFICE_CONNECTIONS"))
    except (ValueError, RecursionError):
        response = result("", None, error=Failure("invalid_operation"))
    print(json.dumps(response, allow_nan=False, separators=(",", ":")))


if __name__ == "__main__":
    main()
