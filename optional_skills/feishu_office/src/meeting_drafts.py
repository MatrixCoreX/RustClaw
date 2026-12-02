"""Prepare private, source-quoted drafts from explicitly stated action items."""

import re

from errors import Failure

ACTION_MARKER = re.compile(
    r"^\s*(?:[-*•]\s+|\d+[.)、]\s*)?"
    r"(?:待办(?:事项)?|行动项|后续行动|action items?|to-?dos?|follow[- ]?ups?)"
    r"\s*[:：]\s*(.+)$",
    re.IGNORECASE,
)
MAX_DRAFTS = 12


def validate_meeting_grant(connection, data):
    if any(
        not connection.get(field) or connection[field] != data[key]
        for field, key in (
            ("tenant_key", "tenant_key"),
            ("app_id", "app_id"),
            ("actor_open_id", "owner_open_id"),
        )
    ):
        raise Failure("meeting_followup_grant_mismatch")


def drafts_from_transcript(provider_data):
    transcript = provider_data.get("transcript") if isinstance(provider_data, dict) else None
    if not isinstance(transcript, str) or not transcript.strip():
        raise Failure("minutes_transcript_unavailable")
    drafts = []
    seen = set()
    for raw in transcript.splitlines():
        line = " ".join(raw.split())
        if not 12 <= len(line) <= 300 or any(ord(char) < 32 for char in line):
            continue
        match = ACTION_MARKER.fullmatch(line)
        if not match:
            continue
        summary = match[1].strip()
        if len(summary) > 200 or summary.casefold() in seen:
            continue
        seen.add(summary.casefold())
        drafts.append({"summary": summary, "source_quote": line})
        if len(drafts) == MAX_DRAFTS:
            break
    return drafts


def preview_text(drafts):
    if not drafts:
        return "妙记已检查，未找到带明确待办标记的原文。"
    items = "\n".join(
        f"{i}. {item['summary']}\n   原文：{item['source_quote']}"
        for i, item in enumerate(drafts, 1)
    )
    return f"已准备 {len(drafts)} 条会议待办草稿。\n{items}\n确认后可在飞书创建待办。"
