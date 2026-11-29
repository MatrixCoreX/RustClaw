import { isDetailUrl, validatePlatformUrl } from "./platforms.mjs";
import { recordPostIdentity } from "./media_identity.mjs";

export const COLLECTION_DOWNLOAD_LIMIT = 20;

export function collectionDownloadPosts(records, runIds, owner) {
  const posts = [];
  const seen = new Set();
  const runs = new Set(runIds);
  if (owner != null) for (const record of records) {
    if (record.owner_user_id !== owner || !runs.has(record.run_id)) continue;
    const sourceUrl = record.video_page_url || record.source_page_url;
    if (typeof sourceUrl !== "string" || sourceUrl.length > 4096 || !isDetailUrl(record.platform, sourceUrl)) continue;
    const share = validatePlatformUrl(record.platform, sourceUrl);
    if (new URL(share).port) continue;
    const itemId = recordPostIdentity(record);
    if (!itemId || seen.has(itemId)) continue;
    seen.add(itemId);
    posts.push({ platform: record.platform, item_id: itemId, run_id: record.run_id, share });
  }
  if (posts.length > COLLECTION_DOWNLOAD_LIMIT) throw new Error("collection_download_limit_exceeded");
  return posts;
}

export function collectionDownloadPolicy(posts) {
  if (!posts.length) return null;
  return {
    activation_requirement: "required",
    completion_requirement: "selected_components",
    require_exact_args: true,
    steps: [{
      component_kind: "original_media",
      capability: "media_download.download_collection",
      input_field: "posts",
      input_value: posts,
    }],
  };
}
