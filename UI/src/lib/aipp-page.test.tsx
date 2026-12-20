import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";

import {
  AippCatalogCard,
  AippCatalogGrid,
  AippMediaItemCard,
  AippTaskActivityCard,
  formatPublishedAt,
  localizedAippCopy,
  readCachedAippCatalog,
  readSelectedAipp,
  writeCachedAippCatalog,
} from "../components/AippPage";
import type { AippCatalogItem, AippMediaItem, AippTaskActivityItem } from "../types/api";

const t = (zh: string, _en: string) => zh;

test("selects AiPP presentation copy by locale with a declared fallback", () => {
  const values = { en: "Media Discovery", zh: "媒体发现" };
  assert.equal(localizedAippCopy(values, "zh", "en"), "媒体发现");
  assert.equal(localizedAippCopy({ en: values.en }, "zh", "en"), "Media Discovery");
});

test("restores the selected AiAPP after a browser refresh", () => {
  const storage = {
    getItem(key: string) {
      return key.endsWith("monitor.aipp.selectedSkill") ? " media_discovery " : null;
    },
  };
  assert.equal(readSelectedAipp(storage), "media_discovery");
  assert.equal(readSelectedAipp(undefined), "");
});

test("reuses only a fresh validated AiAPP catalog while refreshing in the background", () => {
  const values = new Map<string, string>();
  const storage = {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => values.set(key, value),
    removeItem: (key: string) => values.delete(key),
  };
  const app: AippCatalogItem = {
    skill_name: "example",
    package_version: "1.0.0",
    renderer: "collection_feed_v1",
    data_contract: "media_collection_v1",
    icon: "gallery_vertical_end",
    default_locale: "en",
    titles: { en: "Example" },
    descriptions: { en: "Example app" },
    installed: true,
    entrypoint: null,
    bridge_capabilities: [],
    task_channel_scope: null,
  };

  writeCachedAippCatalog(storage, [app], 1_000);
  assert.deepEqual(readCachedAippCatalog(storage, 1_001), [app]);
  assert.deepEqual(readCachedAippCatalog(storage, 1_000 + 5 * 60_000 + 1), []);

  writeCachedAippCatalog(storage, [app], 2_000);
  const key = [...values.keys()][0];
  values.set(key, JSON.stringify({ schema_version: 1, cached_at_ms: 2_000, apps: [{ ...app, installed: "yes" }] }));
  assert.deepEqual(readCachedAippCatalog(storage, 2_001), []);
  writeCachedAippCatalog(storage, [app], 3_000, "node-one:owner-one");
  assert.deepEqual(readCachedAippCatalog(storage, 3_001, "node-one:owner-one"), [app]);
  assert.deepEqual(readCachedAippCatalog(storage, 3_001, "node-two:owner-one"), []);
  writeCachedAippCatalog(storage, [app], 3_000, "node-one:owner-one");
  assert.deepEqual(readCachedAippCatalog(storage, 3_001, "node-one:owner-two"), []);
});

test("keeps media collection automatically refreshed and sortable by collection time", () => {
  const source = readFileSync(new URL("../components/AippPage.tsx", import.meta.url), "utf8");
  assert.match(source, /const AIPP_AUTO_REFRESH_INTERVAL_MS = 10_000/);
  assert.match(source, /document\.visibilityState !== "visible"/);
  assert.match(source, /fetchPage\(true\)/);
  assert.match(source, /params\.set\("cursor_sequence", String\(cursor\)\)/);
  assert.match(source, /limit: String\(AIPP_PAGE_SIZE\)/);
  assert.match(source, /sort_order: sortOrder/);
  assert.match(source, /采集时间：最新优先/);
  assert.match(source, /采集时间：最早优先/);
});

test("renders collected media in three responsive desktop columns", () => {
  const source = readFileSync(new URL("../components/AippPage.tsx", import.meta.url), "utf8");
  assert.match(source, /const AIPP_RESULT_GRID_CLASS = "grid min-w-0 gap-2 md:grid-cols-2 xl:grid-cols-3"/);
  assert.equal((source.match(/className=\{AIPP_RESULT_GRID_CLASS\}/g) || []).length, 2);
  assert.match(source, /sm:grid-cols-\[minmax\(104px,24%\)_minmax\(0,1fr\)\]/);
  assert.match(source, /sm:grid-cols-\[minmax\(104px,24%\)_minmax\(0,1fr\)_auto\]/);
  assert.match(source, /max-h-36 min-h-24/);
});

test("opens both media renderers in a shared viewer before authenticated download", () => {
  const source = readFileSync(new URL("../components/AippPage.tsx", import.meta.url), "utf8");
  assert.match(source, /items\/\$\{item\.global_sequence\}\/preview/);
  assert.match(source, /filename: `media-/);
  assert.match(source, /放大图片/);
  assert.match(source, /if \(open && artifact.kind === "image"\)/);
  assert.equal((source.match(/<AippImageViewer/g) || []).length, 2);
  assert.doesNotMatch(source, /onClick=\{\(\) => void downloadImage\(\)\}/);
});

test("renders an installed AiPP as an application launcher card", () => {
  const app: AippCatalogItem = {
    skill_name: "media_discovery",
    package_version: "0.1.27",
    renderer: "collection_feed_v1",
    data_contract: "media_collection_v1",
    icon: "gallery_vertical_end",
    default_locale: "en",
    titles: { en: "Media Discovery", zh: "媒体发现" },
    descriptions: { en: "Collected media", zh: "查看采集内容" },
    installed: true,
    entrypoint: null,
    bridge_capabilities: [],
    task_channel_scope: null,
  };
  const markup = renderToStaticMarkup(
    <AippCatalogCard app={app} lang="zh" onOpen={() => undefined} onInstall={() => undefined} />,
  );
  assert.match(markup, /^<article/);
  assert.match(markup, /媒体发现/);
  assert.match(markup, /查看采集内容/);
  assert.match(markup, /data-testid="aipp-launcher-icon"/);
  assert.match(markup, /aspect-square/);
  assert.match(markup, /rounded-\[24%\]/);
  assert.match(markup, /aria-label="打开：媒体发现"/);
  assert.match(markup, /title="查看采集内容"/);
  assert.equal((markup.match(/<button/g) || []).length, 1);
  assert.doesNotMatch(markup, /theme-panel|min-h-40|line-clamp-3/);
});

test("keeps app switching in the launcher instead of duplicating apps inside a detail page", () => {
  const source = readFileSync(new URL("../components/AippPage.tsx", import.meta.url), "utf8");
  assert.match(source, /title=\{t\("返回应用列表", "Back to apps"\)\}/);
  assert.doesNotMatch(source, /role="tablist" aria-label="AiAPP"/);
});

test("offers Ai APP reinstallation without changing its skill", () => {
  const app: AippCatalogItem = {
    skill_name: "example",
    package_version: "1.0.0",
    renderer: "sandbox_bundle_v1",
    data_contract: "capability_bridge_v1",
    icon: "panels_top_left",
    default_locale: "en",
    titles: { en: "Example", zh: "示例" },
    descriptions: { en: "Example app", zh: "示例应用" },
    installed: false,
    entrypoint: "aipp/index.html",
    bridge_capabilities: [],
    task_channel_scope: null,
  };
  const markup = renderToStaticMarkup(
    <AippCatalogCard app={app} lang="zh" onOpen={() => undefined} onInstall={() => undefined} />,
  );
  assert.match(markup, /安装 Ai APP/);
  assert.match(markup, /aria-label="安装 Ai APP：示例"/);
  assert.equal((markup.match(/<button/g) || []).length, 1);
  assert.match(markup, /lucide-package-plus/);
  assert.doesNotMatch(markup, /chevron-right/);
});

test("loads sandbox bundles through an opaque iframe and a capability allowlist", () => {
  const source = readFileSync(new URL("../components/AippPage.tsx", import.meta.url), "utf8");
  assert.match(source, /sandbox="allow-scripts allow-downloads"/);
  assert.doesNotMatch(source, /allow-same-origin/);
  assert.match(source, /allowedCapabilities\.has\(request\.capability\)/);
  assert.match(source, /event\.source !== frameRef\.current\?\.contentWindow/);
  assert.match(source, /type === "aipp.ready"/);
  assert.match(source, /entrypoint: "run_capability"/);
  assert.match(source, /idempotency_key: `aipp-\$\{newRequestUuid\(\)\}`/);
  assert.doesNotMatch(source, /crypto\.randomUUID\(/);
  assert.match(source, /AIPP_BRIDGE_MAX_IN_FLIGHT = 4/);
  assert.match(source, /AIPP_BRIDGE_MAX_ARGS_BYTES = 64 \* 1024/);
});

test("only installed apps appear in the launcher", () => {
  const base: AippCatalogItem = {
    skill_name: "installed", package_version: "1", renderer: "collection_feed_v1",
    data_contract: "media_collection_v1", icon: "download", default_locale: "en",
    titles: { en: "Installed" }, descriptions: {}, installed: true,
    entrypoint: null, bridge_capabilities: [], task_channel_scope: null,
  };
  const markup = renderToStaticMarkup(<AippCatalogGrid
    apps={[base, { ...base, skill_name: "removed", titles: { en: "Removed" }, installed: false }]}
    lang="en" onOpen={() => undefined} onInstall={() => undefined} />);
  assert.match(markup, /Installed/);
  assert.doesNotMatch(markup, /Removed|Install Ai APP/);
  assert.equal((markup.match(/data-testid="aipp-launcher-icon"/g) || []).length, 1);
});

test("warns that Ai APP removal also uninstalls its skill while retaining user data", () => {
  const source = readFileSync(new URL("../components/AippPage.tsx", import.meta.url), "utf8");
  assert.match(source, /removeAippAndSkill/);
  assert.match(source, /卸载应用和技能/);
  assert.match(source, /配置和已采集数据会保留/);
  assert.match(source, /最后确认/);
  assert.match(source, /再次确认卸载/);
  assert.match(source, /if \(!finalAccepted \|\| !isCurrent\(\)\) return/);
  assert.doesNotMatch(source, /method:.*"DELETE"/);
  assert.match(source, /安装 Ai APP/);
});

test("renders a media collection record from the current no-OCR contract", () => {
  const item: AippMediaItem = {
    schema_version: 1,
    global_sequence: 42,
    sequence: 7,
    post_sequence: 3,
    image_sequence: 2,
    kind: "image",
    platform: "xiaohongshu",
    source_mode: "topics",
    search_keyword: "example",
    title: "Collected title",
    platform_text: "Platform copy",
    source_url: "https://example.test/source",
    image_url: "https://example.test/image.webp",
    preview_available: false,
    discovered_at: "2026-09-07T00:00:00Z",
    published_at: "2026-09-01",
    engagement: {
      schema_version: 1,
      platform: "xiaohongshu",
      captured_at: "2026-09-07T00:00:00Z",
      metrics: {
        likes: { display: "1.2万", value: null },
        comments: { display: "318", value: 318 },
        favorites: { display: "0", value: 0 },
        shares: { display: "12", value: 12 },
        reads: { display: "1178453", value: 1178453 },
        reposts: { display: "62", value: 62 },
        coins: { display: "0", value: 0 },
        danmaku: { display: "345", value: 345 },
      },
    },
  };
  const markup = renderToStaticMarkup(
    <AippMediaItemCard
      item={item}
      skillName="media_discovery"
      apiFetch={async () => new Response()}
      t={t}
      lang="zh"
    />,
  );
  assert.match(markup, /Collected title/);
  assert.match(markup, /帖子文案/);
  assert.match(markup, /Platform copy/);
  assert.doesNotMatch(markup, /图片文字/);
  assert.match(markup, /xiaohongshu/);
  assert.match(markup, /1\.2万/);
  assert.match(markup, /318/);
  assert.match(markup, /发布：2026-09-01/);
  assert.match(markup, /采集：/);
  assert.match(markup, /评论: 318/);
  assert.match(markup, /收藏: 0/);
  assert.match(markup, /分享: 12/);
  assert.match(markup, /阅读: 1178453/);
  assert.match(markup, /转发: 62/);
  assert.match(markup, /投币: 0/);
  assert.match(markup, /弹幕: 345/);
  assert.doesNotMatch(markup, /播放:/);
  assert.doesNotMatch(markup, /class="truncate"/);
  assert.match(markup, /href="https:\/\/example\.test\/source"/);
  // Pre-render must not bypass the authenticated local-preview fetch with a CDN URL.
  assert.doesNotMatch(markup, /<img/);
});

test("keeps compact Bilibili engagement values fully visible without ellipsis", () => {
  const item: AippMediaItem = {
    schema_version: 1,
    global_sequence: 43,
    sequence: 8,
    post_sequence: 4,
    image_sequence: null,
    kind: "video",
    platform: "bilibili",
    source_mode: "topics",
    search_keyword: "人工智能",
    title: "Bilibili engagement fixture",
    platform_text: "",
    source_url: "https://www.bilibili.com/video/BV1fixture",
    image_url: null,
    preview_available: false,
    discovered_at: "2026-10-21T00:00:00Z",
    engagement: {
      schema_version: 1,
      platform: "bilibili",
      captured_at: "2026-10-21T00:00:00Z",
      metrics: {
        views: { display: "33.1万", value: 331000 },
        likes: { display: "3.4万", value: 34000 },
        comments: { display: "1834", value: 1834 },
        favorites: { display: "1.4万", value: 14000 },
        shares: { display: "1046", value: 1046 },
      },
    },
  };

  const markup = renderToStaticMarkup(
    <AippMediaItemCard
      item={item}
      skillName="media_discovery"
      apiFetch={async () => new Response()}
      t={t}
      lang="zh"
    />,
  );

  for (const value of ["播放 33.1万", "点赞 3.4万", "评论 1834", "收藏 1.4万", "分享 1046"]) {
    assert.match(markup, new RegExp(value));
  }
  assert.match(markup, /flex-wrap/);
  assert.doesNotMatch(markup, /class="truncate"/);
});

test("collection cards expose the same select and delete controls as task activity", () => {
  const item: AippMediaItem = {
    schema_version: 1,
    global_sequence: 42,
    sequence: 7,
    post_sequence: 3,
    image_sequence: 2,
    kind: "image",
    platform: "xiaohongshu",
    source_mode: "topics",
    search_keyword: "example",
    title: "Collected title",
    platform_text: "Platform copy",
    source_url: "https://example.test/source",
    image_url: "https://example.test/image.webp",
    preview_available: false,
    discovered_at: "2026-09-07T00:00:00Z",
    published_at: "2026-09-01",
    engagement: null,
  };
  const markup = renderToStaticMarkup(
    <AippMediaItemCard
      item={item}
      skillName="example_collection"
      apiFetch={async () => new Response()}
      t={t}
      lang="zh"
      selected
      onToggleSelected={() => undefined}
      onDelete={() => undefined}
    />,
  );
  assert.match(markup, /选择这条记录/);
  assert.match(markup, /删除这条记录/);
  assert.ok(markup.indexOf("选择这条记录") > markup.indexOf("查看来源"));
});

test("publication dates keep date-only precision and reject invalid values", () => {
  assert.equal(formatPublishedAt("2026-09-01", "en"), "2026-09-01");
  assert.equal(formatPublishedAt("2026-02-30", "zh"), null);
  assert.equal(formatPublishedAt(undefined, "zh"), null);
  assert.equal(formatPublishedAt("2 days ago", "en"), null);
  assert.equal(formatPublishedAt("not-a-date", "zh"), null);
});

test("renders an image card when only a retained local preview is available", () => {
  const item: AippMediaItem = {
    schema_version: 1,
    global_sequence: 43,
    sequence: 8,
    post_sequence: 4,
    image_sequence: 1,
    kind: "image",
    platform: "xiaohongshu",
    source_mode: "home_feed",
    search_keyword: "",
    title: "Local preview",
    platform_text: "",
    source_url: null,
    image_url: null,
    preview_available: true,
    discovered_at: "2026-09-08T00:00:00Z",
    engagement: null,
  };
  const markup = renderToStaticMarkup(
    <AippMediaItemCard
      item={item}
      skillName="media_discovery"
      apiFetch={async () => new Response()}
      t={t}
      lang="en"
    />,
  );
  assert.match(markup, /Local preview/);
  assert.match(markup, /暂无预览/);
});

test("renders a video cover record without a visual-text section", () => {
  const item: AippMediaItem = {
    schema_version: 1,
    global_sequence: 44,
    sequence: 9,
    post_sequence: 5,
    image_sequence: null,
    kind: "video",
    platform: "douyin",
    source_mode: "home_feed",
    search_keyword: "",
    title: "Video title",
    platform_text: "Author caption",
    source_url: "https://example.test/video",
    image_url: null,
    preview_available: true,
    discovered_at: "2026-09-08T00:00:00Z",
    engagement: null,
  };
  const markup = renderToStaticMarkup(
    <AippMediaItemCard
      item={item}
      skillName="media_discovery"
      apiFetch={async () => new Response()}
      t={t}
      lang="zh"
    />,
  );
  assert.match(markup, /帖子文案/);
  assert.match(markup, /Author caption/);
  assert.doesNotMatch(markup, /画面文字/);
});

test("renders cross-channel media task input, processed content, links, and safe artifacts", () => {
  const item: AippTaskActivityItem = {
    schema_version: 1,
    sequence: 9,
    task_id: "12345678-activity-task",
    channel: "wechat",
    status: "succeeded",
    actions: ["media_download.download", "local_asr.transcribe"],
    input_text: "下载视频号 https://weixin.qq.com/sph/A88dF8Ju34",
    result_text: "已提取视频和平台文案。",
    error_text: null,
    source_urls: ["https://weixin.qq.com/sph/A88dF8Ju34"],
    artifacts: [
      {
        schema_version: 1,
        id: "artifact-video",
        filename: "channels.mp4",
        kind: "video",
        mime_type: "video/mp4",
        size_bytes: 12_428_049,
        download_url: "/v1/tasks/12345678-activity-task/artifacts/artifact-video/content",
        preview_url: "/v1/tasks/12345678-activity-task/artifacts/artifact-video/preview",
      },
      {
        schema_version: 1,
        id: "artifact-article",
        filename: "channels_article.txt",
        kind: "file",
        mime_type: "text/plain",
        size_bytes: 2048,
        download_url: "/v1/tasks/12345678-activity-task/artifacts/artifact-article/content",
        preview_url: null,
      },
    ],
    created_at: "1788846460",
    updated_at: "1788846461",
    event_at_ms: 1788846461000,
  };
  const markup = renderToStaticMarkup(
    <AippTaskActivityCard
      item={item}
      apiFetch={async () => new Response()}
      t={t}
      lang="zh"
    />,
  );
  assert.match(markup, /微信/);
  assert.match(markup, /原始请求/);
  assert.match(markup, /处理结果/);
  assert.match(markup, /已提取视频和平台文案/);
  assert.match(markup, /媒体链接 1/);
  assert.match(markup, /channels\.mp4/);
  assert.match(markup, /channels_article\.txt/);
  assert.match(markup, /预览/);
  assert.match(markup, /2\.0 KB/);
  assert.match(markup, />download</);
  assert.match(markup, />transcribe</);
  assert.doesNotMatch(markup, /选择这条记录/);
  assert.doesNotMatch(markup, /删除这条记录/);
});

test("media activity cards list platforms above the content and session notes below the files", () => {
  const item: AippTaskActivityItem = {
    schema_version: 1, sequence: 1, task_id: "media-session", channel: "ui", status: "succeeded",
    actions: [], input_text: "下载这条视频", result_text: "", error_text: null, source_urls: [],
    created_at: "1788846460", updated_at: "1788846461", event_at_ms: 1788846461000,
    artifacts: [{
      schema_version: 1, id: "video", filename: "clip.mp4", kind: "video", mime_type: "video/mp4",
      size_bytes: 10, download_url: "/v1/tasks/media-session/artifacts/video/content", preview_url: null,
    }],
  };
  const render = (accountUse?: AippTaskActivityItem["account_use"], lang: "zh" | "en" = "zh") =>
    renderToStaticMarkup(<AippTaskActivityCard item={{ ...item, account_use: accountUse }}
      apiFetch={async () => new Response()} t={(zh, en) => lang === "zh" ? zh : en} lang={lang} showAccountUse />);
  const douyin = { schema_version: 1, platform: "douyin", mode: "unknown" } as const;
  const single = render([douyin]);
  assert.match(single, /<header[^>]*><span>抖音<\/span><\/header>/u);
  assert.match(single, /生成文件[\s\S]*<footer[^>]*>[\s\S]*无法确认是否使用登录会话/u);
  assert.doesNotMatch(single.slice(0, single.indexOf("<footer")), /无法确认是否使用登录会话/u);
  assert.doesNotMatch(single.slice(single.indexOf("<footer")), /抖音/u);

  const mixed = render([douyin, { schema_version: 1, platform: "kuaishou", mode: "authenticated_browser" }], "en");
  assert.match(mixed, /<header[^>]*><span>Douyin<\/span><span>Kuaishou<\/span><\/header>/u);
  assert.match(mixed, /<footer[^>]*>[\s\S]*Douyin · Login-session use could not be confirmed[\s\S]*Kuaishou · Requests included login credentials/u);

  const legacy = render();
  assert.doesNotMatch(legacy, /<header/u);
  assert.match(legacy, /<footer[^>]*>[\s\S]*本次账号使用情况未记录/u);
});

test("renders resource pressure as readable copy and hides redundant cancellation errors", () => {
  const base: AippTaskActivityItem = {
    schema_version: 1,
    sequence: 10,
    task_id: "12345678-failed-task",
    channel: "ui",
    status: "failed",
    actions: ["media_download.download"],
    input_text: "https://v.douyin.com/example/",
    result_text: "",
    error_text: "resource_admission_unavailable",
    source_urls: ["https://v.douyin.com/example/"],
    artifacts: [],
    created_at: "1788846460",
    updated_at: "1788846461",
    event_at_ms: 1788846461000,
  };
  const failedMarkup = renderToStaticMarkup(
    <AippTaskActivityCard item={base} apiFetch={async () => new Response()} t={t} lang="zh" />,
  );
  assert.match(failedMarkup, /设备当前资源紧张，任务尚未开始，请稍后重试。/);
  assert.doesNotMatch(failedMarkup, /resource_admission_unavailable|__RC_SKILL_ERROR__/);

  const canceledMarkup = renderToStaticMarkup(
    <AippTaskActivityCard
      item={{ ...base, status: "canceled", error_text: "user_cancelled" }}
      apiFetch={async () => new Response()}
      t={t}
      lang="zh"
    />,
  );
  assert.match(canceledMarkup, /已取消/);
  assert.doesNotMatch(canceledMarkup, /user_cancelled/);
});

test("collection download cards show artifacts and distinct per-post outcomes", () => {
  const taskId = "collection-download";
  const item: AippTaskActivityItem = {
    schema_version: 1, sequence: 1, task_id: taskId, channel: "wechat", status: "succeeded",
    actions: ["fixture.run_once"], input_text: "采集并下载两条", result_text: "", error_text: null,
    source_urls: [], created_at: "1795926607", updated_at: "1795926625", event_at_ms: 1795926625000,
    collection_download: { schema_version: 1, requested: 6, succeeded: 1, failed: 5, items: [
      { platform: "tiktok", source_url: "https://www.tiktok.com/@fixture/video/111", status: "succeeded", file_count: 1, error_code: null },
      { platform: "tiktok", source_url: null, status: "failed", file_count: 0, error_code: "media_not_found" },
    ] },
    artifacts: [{ schema_version: 1, id: "video-fixture", filename: "01-video.mp4", kind: "video",
      mime_type: "video/mp4", size_bytes: 10, download_url: `/v1/tasks/${taskId}/artifacts/video-fixture/content`, preview_url: null }],
  };
  const html = renderToStaticMarkup(<AippTaskActivityCard item={item} apiFetch={async () => new Response()} t={t} lang="zh" />);
  assert.match(html, /下载成功 1 \/ 6 条/);
  assert.match(html, /01-video\.mp4/);
  assert.match(html, /下载失败/);
  assert.match(html, /平台未提供可下载的媒体/);
  assert.match(html, /显示 2 条作品明细/);
});

test("lets the generic task activity renderer select and delete records without skill-specific branches", () => {
  const item: AippTaskActivityItem = {
    schema_version: 1,
    sequence: 9,
    task_id: "12345678-activity-task",
    channel: "wechat",
    status: "succeeded",
    actions: ["download"],
    input_text: "https://media.example.test/post/1",
    result_text: "ok",
    error_text: null,
    source_urls: [],
    artifacts: [],
    created_at: "1788846460",
    updated_at: "1788846461",
    event_at_ms: 1788846461000,
  };
  const markup = renderToStaticMarkup(
    <AippTaskActivityCard
      item={item}
      apiFetch={async () => new Response()}
      t={t}
      lang="zh"
      selected
      onToggleSelected={() => undefined}
      onDelete={() => undefined}
    />,
  );
  assert.match(markup, /选择这条记录/);
  assert.match(markup, /删除这条记录/);
  assert.match(markup, /type="checkbox"/);
  assert.ok(markup.indexOf("选择这条记录") > markup.indexOf("微信"));
});

test("previews every image artifact and keeps the select control to the right of image-bearing rows", () => {
  const item: AippTaskActivityItem = {
    schema_version: 1,
    sequence: 9,
    task_id: "12345678-activity-task",
    channel: "wechat",
    status: "succeeded",
    actions: ["download"],
    input_text: "https://media.example.test/post/1",
    result_text: "ok",
    error_text: null,
    source_urls: [],
    artifacts: [
      {
        schema_version: 1,
        id: "image-1",
        filename: "note_01.webp",
        kind: "image",
        mime_type: "image/webp",
        size_bytes: 12345,
        download_url: "/v1/tasks/12345678-activity-task/artifacts/image-1/content",
        preview_url: "/v1/tasks/12345678-activity-task/artifacts/image-1/content?disposition=inline",
      },
      {
        schema_version: 1,
        id: "image-2",
        filename: "note_02.webp",
        kind: "image",
        mime_type: "image/webp",
        size_bytes: 23456,
        download_url: "/v1/tasks/12345678-activity-task/artifacts/image-2/content",
        preview_url: "/v1/tasks/12345678-activity-task/artifacts/image-2/content?disposition=inline",
      },
    ],
    created_at: "1788846460",
    updated_at: "1788846461",
    event_at_ms: 1788846461000,
  };
  const markup = renderToStaticMarkup(
    <AippTaskActivityCard
      item={item}
      apiFetch={async () => new Response()}
      t={t}
      lang="zh"
      selected
      onToggleSelected={() => undefined}
      onDelete={() => undefined}
    />,
  );
  assert.match(markup, /上一张图片/);
  assert.match(markup, /下一张图片/);
  assert.match(markup, /1 \/ 2/);
  assert.match(markup, /note_01\.webp/);
  assert.match(markup, /note_02\.webp/);
  assert.ok(markup.indexOf("选择这条记录") > markup.indexOf("放大图片"));
});

test("lets the generic task activity renderer preview and download video artifacts", () => {
  const item: AippTaskActivityItem = {
    schema_version: 1,
    sequence: 9,
    task_id: "12345678-activity-task",
    channel: "wechat",
    status: "succeeded",
    actions: ["download"],
    input_text: "https://media.example.test/video/1",
    result_text: "ok",
    error_text: null,
    source_urls: [],
    artifacts: [{
      schema_version: 1,
      id: "video-1",
      filename: "clip.mp4",
      kind: "video",
      mime_type: "video/mp4",
      size_bytes: 6_315_211,
      download_url: "/v1/tasks/12345678-activity-task/artifacts/video-1/content",
      preview_url: "/v1/tasks/12345678-activity-task/artifacts/video-1/content?disposition=inline",
    }],
    created_at: "1788846460",
    updated_at: "1788846461",
    event_at_ms: 1788846461000,
  };
  const markup = renderToStaticMarkup(
    <AippTaskActivityCard
      item={item}
      apiFetch={async () => new Response()}
      t={t}
      lang="zh"
      selected
      onToggleSelected={() => undefined}
      onDelete={() => undefined}
    />,
  );
  assert.match(markup, /展开视频/);
  assert.doesNotMatch(markup, /<video|正在准备可播放预览/);
  assert.match(markup, /clip\.mp4/);
  assert.ok(markup.indexOf("选择这条记录") > markup.indexOf("展开视频"));
});

test("supports the generic task activity AiAPP renderer without skill-specific core UI branches", () => {
  const source = readFileSync(new URL("../components/AippPage.tsx", import.meta.url), "utf8");
  assert.match(source, /const activityView = selectedApp\?\.renderer === "task_activity_v1" \|\| collectionDownloads/);
  assert.match(source, /if \(collectionDownloads\) params\.set\("view", "downloads"\)/);
  assert.match(source, /params\.set\("channel", activityChannel\)/);
  assert.match(source, /params\.set\("status", activityStatus\)/);
  assert.match(source, /搜索原始请求或处理结果/);
  assert.match(source, /全部记录/);
  assert.match(source, /activityPage\?\.total_item_count/);
  assert.match(source, /\/items\/remove/);
  assert.match(source, /本页全选/);
  assert.match(source, /删除已选/);
  assert.match(source, /global_sequences/);
  assert.match(source, /activityImageArtifacts/);
  assert.match(source, /activityVideoArtifacts/);
  assert.match(source, /images=\{viewerImages\}/);
  assert.match(source, /className=\{AIPP_RESULT_GRID_CLASS\}/);
  assert.doesNotMatch(source, /selectedSkill === "media_download"/);
  assert.doesNotMatch(source, /selectedSkill === "media_discovery"/);
});


test("offers record-only deletion and explicit disk deletion in both media result views", () => {
  const source = readFileSync(new URL("../components/AippPage.tsx", import.meta.url), "utf8");
  assert.match(source, /await choose\(\{[\s\S]*?value: "record_only"[\s\S]*?value: "record_and_files"/);
  assert.match(source, /deleteFiles === null \|\| !isCurrentRemovalView\(\)/);
  assert.match(source, /delete_files: deleteFiles/);
  assert.match(source, /removeRecords\(\{ task_ids: uniqueIds \}, deleteFiles\)/);
  assert.match(source, /removeRecords\(\{ global_sequences: uniqueIds \}, deleteFiles\)/);
  assert.doesNotMatch(source, /onDelete=\{collectionDownloads \? undefined/);
});

test("activity metrics preserve zero model calls and omit unknown token counts", () => {
  const item: AippTaskActivityItem = {
    schema_version: 1, sequence: 1, task_id: "usage", channel: "ui", status: "succeeded",
    actions: [], input_text: "sample", result_text: "ok", error_text: null, source_urls: [],
    created_at: "1", updated_at: "2", event_at_ms: 2000, artifacts: [],
    metrics: { calls: 0, elapsed_seconds: 1, input_tokens: null },
  };
  const render = () => renderToStaticMarkup(<AippTaskActivityCard item={item}
    apiFetch={async () => new Response()} t={(_zh, en) => en} lang="en" />);
  assert.match(render(), /Model calls 0/u);
  assert.doesNotMatch(render(), /tokens/u);
  item.metrics = { input_tokens: 93, output_tokens: 4 };
  assert.match(render(), /Input 93 tokens/u);
  assert.match(render(), /Output 4 tokens/u);
});
