import { createWriteStream } from "node:fs";
import fs from "node:fs/promises";
import path from "node:path";
import { Readable, Transform } from "node:stream";
import { pipeline } from "node:stream/promises";

const MEDIA_DOMAINS = [
  "kuaishou.com", "gifshow.com", "kwimgs.com", "yximgs.com", "ksyuncdn.com",
  "kwaicdn.com", "djvod.ndcimgs.com",
];
const MAX_VIDEO_BYTES = 128 * 1024 * 1024;

function trustedMediaUrl(value) {
  if (typeof value !== "string" || value.length > 8192) return null;
  try {
    const url = new URL(value);
    if (url.protocol !== "https:" || url.username || url.password || url.port
      || !MEDIA_DOMAINS.some(domain => url.hostname === domain || url.hostname.endsWith(`.${domain}`))) return null;
    return url.href;
  } catch {
    return null;
  }
}

export async function kuaishouRenderedOriginal(scope, page, itemId) {
  const urls = await scope.locator("video:visible").evaluateAll(videos =>
    videos.map(video => video.currentSrc || video.getAttribute("src")).filter(Boolean)).catch(() => []);
  const trusted = [...new Set(urls.map(trustedMediaUrl).filter(Boolean))];
  if (trusted.length === 1) return trusted[0];

  // A MediaSource-backed player may expose only a blob URL. Use the exact
  // visible post's already loaded feed record for its progressive MP4.
  const fallback = await page.evaluate(id => Object.values(window.INIT_STATE || {})
    .flatMap(entry => Array.isArray(entry?.feeds) ? entry.feeds : [])
    .map(entry => entry?.photo)
    .filter(photo => photo?.id === id)
    .flatMap(photo => [photo.photoH264Url, photo.photoUrl, photo.playUrl].filter(value => typeof value === "string"))
    .slice(0, 12), itemId.replace(/^kuaishou:/u, "")).catch(() => []);
  return fallback.map(trustedMediaUrl).find(Boolean) || null;
}

export async function saveKuaishouRenderedOriginal(directory, itemId, source, maxBytes, fetchMedia = fetch) {
  const url = trustedMediaUrl(source);
  if (!url || !/^kuaishou:[A-Za-z0-9_-]{8,80}$/u.test(itemId)) return null;
  const limit = Math.min(MAX_VIDEO_BYTES, maxBytes);
  if (limit < 12) return null;
  const filename = `${itemId.replace(":", "-")}.mp4`;
  const destination = path.join(directory, filename);
  const temporary = `${destination}.part`;
  let bytes = 0;
  let prefix = Buffer.alloc(0);
  try {
    const response = await fetchMedia(url, {
      redirect: "error",
      signal: AbortSignal.timeout(45_000),
      headers: { Referer: "https://www.kuaishou.com/" },
    });
    const type = response.headers.get("content-type")?.split(";")[0].trim().toLowerCase();
    const length = Number(response.headers.get("content-length"));
    if (response.status !== 200 || !response.body
      || !["video/mp4", "application/octet-stream"].includes(type) || length > limit) {
      await response.body?.cancel();
      return null;
    }
    await fs.mkdir(directory, { recursive: true });
    const meter = new Transform({
      transform(chunk, _encoding, callback) {
        bytes += chunk.length;
        if (bytes > limit) {
          callback(new Error("media_size_limit"));
          return;
        }
        if (prefix.length < 12) prefix = Buffer.concat([prefix, chunk.subarray(0, 12 - prefix.length)]);
        callback(null, chunk);
      },
    });
    await pipeline(Readable.fromWeb(response.body), meter, createWriteStream(temporary, { flags: "wx", mode: 0o600 }));
    if (prefix.length < 12 || prefix.toString("ascii", 4, 8) !== "ftyp" || (length > 0 && bytes !== length)) return null;
    await fs.rename(temporary, destination);
    return { kind: "video", path: destination, media_type: "video/mp4", filename, size_bytes: bytes };
  } catch {
    return null;
  } finally {
    await fs.unlink(temporary).catch(() => {});
  }
}
