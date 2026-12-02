"""Explicit Feishu OpenAPI operations exposed to the planner."""

from dataclasses import dataclass


@dataclass(frozen=True)
class Operation:
    method: str
    path: str
    description: str
    identity: str = "either"
    query: str = ""
    data: str = ""
    write: bool = False
    dedup: str = ""


PAGING = "page_size:int page_token:str"
USER_ID = "user_id_type:str"

OPERATIONS = {
    "search_documents": Operation("POST", "/search/v2/doc_wiki/search", "Search authorized documents and knowledge pages by keyword.", data="!query:str page_size:int page_token:str"),
    "read_document": Operation("GET", "/docx/v1/documents/{document_id}/raw_content", "Read the text of a document by its document ID.", query="lang:int"),
    "read_document_blocks": Operation("GET", "/docx/v1/documents/{document_id}/blocks", "Read document blocks and their references.", query=PAGING),
    "create_document": Operation("POST", "/docx/v1/documents", "Create an empty document in the specified authorized folder.", data="!folder_token:str !title:str", write=True),
    "append_document_blocks": Operation("POST", "/docx/v1/documents/{document_id}/blocks/{block_id}/children", "Insert validated Feishu content blocks into a document.", query="document_revision_id:int", data="!children:list index:int", write=True, dedup="query.client_token"),
    "get_wiki_node": Operation("GET", "/wiki/v2/spaces/get_node", "Resolve a knowledge page token to its source document.", query="!token:str obj_type:str"),
    "list_wiki_nodes": Operation("GET", "/wiki/v2/spaces/{space_id}/nodes", "List nodes in an authorized knowledge space.", query=f"{PAGING} parent_node_token:str"),
    "list_drive_files": Operation("GET", "/drive/v1/files", "List files in the specified authorized Drive folder.", query=f"!folder_token:str {PAGING}"),
    "upload_drive_file": Operation("POST", "/drive/v1/files/upload_all", "Upload a workspace file to a specified Feishu Drive folder.", data="!file_path:str !parent_node:str file_name:str", write=True),
    "upload_document_media": Operation("POST", "/drive/v1/medias/upload_all", "Upload a workspace file or image for an authorized document or Base.", data="!file_path:str !parent_node:str !parent_type:str file_name:str", write=True),
    "download_drive_file": Operation("GET", "/drive/v1/files/{file_token}/download", "Save an authorized Drive file as a task artifact.", data="!file_name:str"),
    "download_document_media": Operation("GET", "/drive/v1/medias/{file_token}/download", "Save a document attachment as a task artifact.", data="!file_name:str"),
    "share_drive_file": Operation("POST", "/drive/v1/permissions/{token}/members", "Grant one specified person view or edit access to one file.", query="!type:str need_notification:bool", data="!member_type:str !member_id:str !perm:str", write=True),
    "list_sheets": Operation("GET", "/sheets/v3/spreadsheets/{spreadsheet_token}/sheets/query", "List sheet identifiers for a spreadsheet."),
    "read_sheet_cells": Operation("GET", "/sheets/v2/spreadsheets/{spreadsheet_token}/values/{range}", "Read a specified range of spreadsheet cells."),
    "write_sheet_cells": Operation("PUT", "/sheets/v2/spreadsheets/{spreadsheet_token}/values", "Replace the values in one explicitly selected spreadsheet range.", data="!valueRange:object", write=True),
    "search_base_records": Operation("POST", "/bitable/v1/apps/{app_token}/tables/{table_id}/records/search", "Read or filter records in a specified Base table.", query=PAGING, data="view_id:str field_names:list filter:object sort:list"),
    "create_base_record": Operation("POST", "/bitable/v1/apps/{app_token}/tables/{table_id}/records", "Add one record to a specified Base table.", data="!fields:object", write=True, dedup="query.client_token"),
    "list_base_workflows": Operation("GET", "/bitable/v1/apps/{app_token}/workflows", "List automations for one authorized Base app.", query=PAGING),
    "set_base_workflow_state": Operation("PUT", "/bitable/v1/apps/{app_token}/workflows/{workflow_id}", "Enable or disable one specified Base automation.", data="!status:str", write=True),
    "read_whiteboard": Operation("GET", "/board/v1/whiteboards/{whiteboard_id}/nodes", "Read nodes from an authorized whiteboard."),
    "add_whiteboard_nodes": Operation("POST", "/board/v1/whiteboards/{whiteboard_id}/nodes", "Insert nodes into an authorized whiteboard while preserving existing nodes.", data="!nodes:list", write=True),
    "list_calendar_events": Operation("GET", "/calendar/v4/calendars/{calendar_id}/events", "List events in a calendar within a supplied time window.", query=f"!start_time:str !end_time:str {PAGING}"),
    "query_freebusy": Operation("POST", "/calendar/v4/freebusy/list", "Check availability for one specified person or room.", data="!time_min:str !time_max:str user_id:str room_id:str only_busy:bool"),
    "list_meeting_rooms": Operation("GET", "/vc/v1/rooms", "List authorized meeting rooms.", identity="tenant", query=PAGING),
    "create_calendar_event": Operation("POST", "/calendar/v4/calendars/{calendar_id}/events", "Create a scheduled event on one authorized calendar.", data="!summary:str !start_time:object !end_time:object description:str", write=True, dedup="query.idempotency_key"),
    "list_tasks": Operation("GET", "/task/v2/tasks", "List tasks available to the selected identity.", query=f"{PAGING} completed:bool type:str"),
    "get_task": Operation("GET", "/task/v2/tasks/{task_guid}", "Read one Feishu task by its task GUID."),
    "create_task": Operation("POST", "/task/v2/tasks", "Create a Feishu to-do task.", data="!summary:str description:str due:object", write=True, dedup="data.client_token"),
    "read_project_items": Operation("POST", "/open_api/{project_key}/work_item/{work_item_type_key}/query", "Read selected work items in a Feishu Project space.", identity="project", data="!work_item_ids:list fields:list"),
    "create_project_item": Operation("POST", "/open_api/{project_key}/work_item/create", "Create one work item in an authorized Feishu Project space.", identity="project", data="!work_item_type_key:str !name:str template_id:int field_value_pairs:list", write=True),
    "get_approval": Operation("GET", "/approval/v4/instances/{instance_id}", "Read a specified Feishu approval instance.", identity="tenant"),
    "create_approval": Operation("POST", "/approval/v4/instances", "Submit a Feishu approval as the configured tenant actor.", identity="tenant", data="!approval_code:str !form:list", write=True, dedup="data.uuid"),
    "approve_approval_task": Operation("POST", "/approval/v4/tasks/approve", "Approve a specific task as the configured Feishu approver.", identity="tenant", data="!approval_code:str !instance_code:str !task_id:str comment:str", write=True),
    "reject_approval_task": Operation("POST", "/approval/v4/tasks/reject", "Reject a specific task as the configured Feishu approver.", identity="tenant", data="!approval_code:str !instance_code:str !task_id:str comment:str", write=True),
    "get_helpdesk_ticket": Operation("GET", "/helpdesk/v1/tickets/{ticket_id}", "Read a specified Help Desk ticket.", identity="tenant"),
    "update_helpdesk_ticket": Operation("PUT", "/helpdesk/v1/tickets/{ticket_id}", "Update the status or comment of a specified Help Desk ticket.", identity="user", data="status:int comment:str", write=True),
    "get_meeting": Operation("GET", "/vc/v1/meetings/{meeting_id}", "Read information for an authorized video meeting."),
    "get_recording": Operation("GET", "/vc/v1/meetings/{meeting_id}/recording", "Read the recording metadata for an authorized meeting."),
    "set_recording_viewer": Operation("PATCH", "/vc/v1/meetings/{meeting_id}/recording/set_permission", "Grant or revoke one approved person's viewer access to a completed recording.", identity="user", data="!open_id:str !allow:bool", write=True),
    "start_recording": Operation("PATCH", "/vc/v1/meetings/{meeting_id}/recording/start", "Start a meeting recording as the consenting user.", identity="user", data="timezone:int", write=True),
    "stop_recording": Operation("PATCH", "/vc/v1/meetings/{meeting_id}/recording/stop", "Stop a meeting recording as the consenting user.", identity="user", write=True),
    "get_minutes": Operation("GET", "/minutes/v1/minutes/{minute_token}", "Read the metadata of an authorized Minutes recording."),
    "read_minutes_transcript": Operation("GET", "/minutes/v1/minutes/{minute_token}/transcript", "Read the UTF-8 transcript of an authorized Minutes recording.", query="need_speaker:bool need_timestamp:bool"),
    "preview_minutes_followups": Operation("GET", "/minutes/v1/minutes/{minute_token}/transcript", "Prepare private follow-up drafts from action items explicitly stated in authorized meeting Minutes.", identity="user", data="!tenant_key:str !owner_open_id:str !app_id:str"),
    "subscribe_minutes_events": Operation("POST", "/minutes/v1/minutes/subscription", "Subscribe the consenting user to the Minutes generated event in the configured Feishu app.", identity="user", data="!tenant_key:str !owner_open_id:str !app_id:str", write=True),
    "unsubscribe_minutes_events": Operation("POST", "/minutes/v1/minutes/unsubscription", "Unsubscribe the consenting user from the Minutes generated event in the configured Feishu app.", identity="user", data="!tenant_key:str !owner_open_id:str !app_id:str", write=True),
    "create_minutes_followup": Operation("POST", "/task/v2/tasks", "Create one confirmed task from a quote verified in authorized meeting Minutes.", identity="user", data="!minute_token:str !source_quote:str !summary:str assignee_open_id:str", write=True, dedup="data.client_token"),
    "get_mail": Operation("GET", "/mail/v1/user_mailboxes/{user_mailbox_id}/messages/{message_id}", "Read a message in the consenting user's mailbox.", identity="user"),
    "create_mail_draft": Operation("POST", "/mail/v1/user_mailboxes/{user_mailbox_id}/drafts", "Save a draft in the consenting user's mailbox.", identity="user", data="!raw:str", write=True),
    "send_mail_draft": Operation("POST", "/mail/v1/user_mailboxes/{user_mailbox_id}/drafts/{draft_id}/send", "Send one explicitly selected draft from the consenting user's mailbox.", identity="user", write=True),
    "get_contact": Operation("GET", "/contact/v3/users/{user_id}", "Read one contact by Feishu open ID.", query=USER_ID),
    "get_chat": Operation("GET", "/im/v1/chats/{chat_id}", "Read details for one authorized group.", query=USER_ID),
    "add_chat_members": Operation("POST", "/im/v1/chats/{chat_id}/members", "Invite explicit Feishu users into a specified group.", query="!member_id_type:str", data="!id_list:list", write=True),
    "get_department": Operation("GET", "/contact/v3/departments/{department_id}", "Read one authorized department.", query="department_id_type:str user_id_type:str"),
    "rename_department": Operation("PATCH", "/contact/v3/departments/{department_id}", "Rename one explicitly approved department within the app's configured scope.", identity="tenant", data="!name:str", write=True),
    "search_employees": Operation("POST", "/corehr/v2/employees/search", "Read approved employee fields for specific employment IDs.", identity="tenant", query=PAGING, data="!employment_id_list:list !fields:list"),
    "query_attendance": Operation("POST", "/attendance/v1/user_tasks/query", "Read attendance over an explicit date range for specified users.", query="!employee_type:str", data="!user_ids:list !check_date_from:int !check_date_to:int"),
    "get_okrs": Operation("GET", "/okr/v1/okrs/batch_get", "Read specified OKRs by ID.", query="!okr_ids:list lang:str"),
    "get_application": Operation("GET", "/application/v6/applications/{app_id}", "Read application information in the authorized tenant.", identity="tenant", query="!lang:str"),
    "list_audit_events": Operation("GET", "/admin/v1/audit_infos", "Read audit events for an explicit time range.", identity="tenant", query=f"!oldest:int !latest:int {PAGING} event_name:str event_module:int"),
}
