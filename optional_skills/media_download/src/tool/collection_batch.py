"""Validate the bounded list of public post URLs from a completed collection."""

import re
from urllib.parse import urlsplit


MAX_COLLECTION_POSTS = 20
PLATFORM_DOMAINS = {
    "douyin": ("douyin.com", "iesdouyin.com"),
    "xiaohongshu": ("xiaohongshu.com", "xhslink.com"),
    "kuaishou": ("kuaishou.com", "gifshow.com"),
    "toutiao": ("toutiao.com", "toutiaoimg.cn", "weitoutiao.zjurl.cn"),
    "weibo": ("weibo.com", "weibo.cn"),
    "tiktok": ("tiktok.com",),
    "youtube": ("youtube.com", "youtu.be"),
    "bilibili": ("bilibili.com", "b23.tv"),
}
RUN_ID = re.compile(r"run_[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}")
ITEM_ID = re.compile(r"[A-Za-z0-9_.:-]{1,160}")


def collection_posts(value: object) -> list[dict[str, str]]:
    if not isinstance(value, list) or not 1 <= len(value) <= MAX_COLLECTION_POSTS:
        raise ValueError("The collection requires between one and twenty posts.")
    posts = []
    seen = set()
    for post in value:
        if not isinstance(post, dict) or set(post) != {"platform", "share", "item_id", "run_id"}:
            raise ValueError("Invalid collected post.")
        if not all(isinstance(field, str) for field in post.values()):
            raise ValueError("Invalid collected post fields.")
        platform, share, item_id, run_id = (post[key] for key in ("platform", "share", "item_id", "run_id"))
        if (platform not in PLATFORM_DOMAINS or not RUN_ID.fullmatch(run_id)
                or not ITEM_ID.fullmatch(item_id) or not item_id.startswith(f"{platform}:")
                or len(share) > 4096 or any(c.isspace() or ord(c) < 32 for c in share)):
            raise ValueError("Invalid collected post fields.")
        url = urlsplit(share)
        host = url.hostname or ""
        if (url.scheme != "https" or url.username is not None or url.password is not None
                or url.port not in (None, 443)
                or not any(host == domain or host.endswith(f".{domain}") for domain in PLATFORM_DOMAINS[platform])):
            raise ValueError("Invalid collected post URL.")
        if item_id not in seen:
            posts.append(post.copy())
            seen.add(item_id)
    return posts
