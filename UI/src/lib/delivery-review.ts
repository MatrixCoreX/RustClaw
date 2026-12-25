import { appStorageKey } from "./product-identity";

export type DeliveryItem = {
  task_id: string;
  channel: string;
  updated_at: number;
  action: "review_binding" | "verify_receipt" | "review_result";
  provider_rejected?: boolean;
  reviewed?: boolean;
};

// Browser-local acknowledgement is never evidence of provider delivery.
export function reviewKey(scope: string): string {
  return scope ? appStorageKey(`ui.deliveryReview.v1.${scope}`) : "";
}

export function reviewVersion(item: DeliveryItem): string {
  return JSON.stringify([item.task_id, item.channel, item.updated_at, item.action, !!item.provider_rejected]);
}

export function readReviews(raw: string | null): string[] {
  if (!raw || raw.length > 512_000) return [];
  try {
    const parsed: unknown = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.filter((v): v is string => typeof v === "string" && v.length <= 1024).slice(-256) : [];
  } catch {
    return [];
  }
}

export function updateReviews(previous: string[], version: string, archive: boolean): string[] {
  const next = previous.filter(value => value !== version);
  if (archive) next.push(version);
  return next.slice(-256);
}
