import fs from "node:fs/promises";
import path from "node:path";
import { randomUUID } from "node:crypto";
import { ENGAGEMENT_METRICS } from "./engagement.mjs";

export const VIDEO_COLUMNS = [
  "sequence",
  "global_sequence",
  "platform",
  "browser_mode",
  "source_mode",
  "search_keyword",
  "discovery_source_url",
  "title",
  "platform_text",
  "cover_screenshot_path",
  "cover_capture_source",
  "video_page_url",
  "discovered_at",
  "published_at",
  "publication_text",
  "publication_source",
  "engagement_captured_at",
  "views",
  "likes",
  "comments",
  "favorites",
  "shares",
  "reads",
  "reposts",
  "coins",
  "danmaku",
];

export const IMAGE_COLUMNS = [
  "sequence",
  "global_sequence",
  "post_sequence",
  "image_sequence",
  "platform",
  "browser_mode",
  "source_mode",
  "search_keyword",
  "discovery_source_url",
  "title",
  "platform_text",
  "image_url",
  "image_screenshot_path",
  "source_page_url",
  "discovered_at",
  "published_at",
  "publication_text",
  "publication_source",
  "engagement_captured_at",
  "views",
  "likes",
  "comments",
  "favorites",
  "shares",
  "reads",
  "reposts",
  "coins",
  "danmaku",
];

const ENGAGEMENT_COLUMNS = new Set(ENGAGEMENT_METRICS);

function spreadsheetSafe(value) {
  const text = value == null ? "" : String(value);
  return /^[\t\r\n ]*[=+\-@]/u.test(text) ? `'${text}` : text;
}

export function csvCell(value) {
  return `"${spreadsheetSafe(value).replaceAll('"', '""')}"`;
}

export function renderCsv(columns, records) {
  const lines = [columns.map(csvCell).join(",")];
  for (const record of records) {
    lines.push(columns.map((column) => csvCell(recordColumnValue(record, column))).join(","));
  }
  return `\uFEFF${lines.join("\r\n")}\r\n`;
}

function recordColumnValue(record, column) {
  if (column === "engagement_captured_at") return record.engagement?.captured_at;
  if (ENGAGEMENT_COLUMNS.has(column)) return record.engagement?.metrics?.[column]?.display;
  return record[column];
}

export async function writeAtomic(filePath, content, { createOnly = false } = {}) {
  await fs.mkdir(path.dirname(filePath), { recursive: true });
  const temporary = `${filePath}.tmp-${process.pid}-${randomUUID()}`;
  const handle = await fs.open(temporary, "wx", 0o600);
  let renamed = false;
  try {
    try {
      await handle.writeFile(content, "utf8");
      await handle.sync();
    } finally {
      await handle.close();
    }
    // Only link a fully written inode. A conflicting immutable record must survive.
    if (createOnly) await fs.link(temporary, filePath);
    else {
      await fs.rename(temporary, filePath);
      renamed = true;
    }
  } finally {
    if (!renamed) await fs.rm(temporary, { force: true });
  }
}

export async function exportRecordCsv(root, records) {
  const exportRoot = path.join(root, "exports");
  const videos = records
    .filter((record) => record.kind === "video")
    .sort((left, right) => left.sequence - right.sequence);
  const images = records
    .filter((record) => record.kind === "image")
    .sort((left, right) => left.sequence - right.sequence);
  const videoPath = path.join(exportRoot, "videos.csv");
  const imagePath = path.join(exportRoot, "images.csv");
  await writeAtomic(videoPath, renderCsv(VIDEO_COLUMNS, videos));
  await writeAtomic(imagePath, renderCsv(IMAGE_COLUMNS, images));
  return { videoPath, imagePath, videoCount: videos.length, imageCount: images.length };
}
