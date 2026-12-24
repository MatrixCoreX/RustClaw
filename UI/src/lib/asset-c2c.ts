import { secp256k1 } from "@noble/curves/secp256k1.js";
import { base58 } from "@scure/base";
import { hexToBytes } from "@noble/hashes/utils.js";
import {
  assertNniPrivateKeyOperationsAllowed, signNniOwnerChallenge, validateNniOwnerPublicKey,
} from "./nni-owner-public-key";

export type Translate = (zh: string, en: string) => string;
type Fetch = (path: string, init?: RequestInit) => Promise<Response>;
type Operation = "list" | "sellable" | "detail" | "publish" | "withdraw";
export type Call = (operation: Operation, data: object) => Promise<unknown>;
export type Area = { country: string; province: string; city: string; district: string };
export type Terms = Area & {
  side: "sell" | "buy"; asset: "USD"; fiat: "CNY" | "USD"; quantity: string; price: string;
};
export type Contact = { method: "wechat" | "telegram" | "phone"; contact: string };
export type Summary = Terms & { owner: string; id: string; at: number; expires: number };
export type Listing = Summary & Contact;
export type Payment = { listing: Listing; recipient: string; owner: string };

const domain = { v: 1, network: "nni-main", cluster: "nni-cluster-1" };
const day = 86400;
const max = 9223372036854775807n;
const methods = {
  wechat: /^[A-Za-z][A-Za-z0-9_-]{5,19}$/,
  telegram: /^@?[A-Za-z][A-Za-z0-9_]{4,31}$/,
  phone: /^\+?[0-9][0-9 ()-]{4,22}[0-9]$/,
};
export const emptyArea = { country: "", province: "", city: "", district: "" };
export const countries = "AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ BA BB BD BE BF BG BH BI BJ BL BM BN BO BQ BR BS BT BV BW BY BZ CA CC CD CF CG CH CI CK CL CM CN CO CR CU CV CW CX CY CZ DE DJ DK DM DO DZ EC EE EG EH ER ES ET FI FJ FK FM FO FR GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS GT GU GW GY HK HM HN HR HT HU ID IE IL IM IN IO IQ IR IS IT JE JM JO JP KE KG KH KI KM KN KP KR KW KY KZ LA LB LC LI LK LR LS LT LU LV LY MA MC MD ME MF MG MH MK ML MM MN MO MP MQ MR MS MT MU MV MW MX MY MZ NA NC NE NF NG NI NL NO NP NR NU NZ OM PA PE PF PG PH PK PL PM PN PR PS PT PW PY QA RE RO RS RU RW SA SB SC SD SE SG SH SI SJ SK SL SM SN SO SR SS ST SV SX SY SZ TC TD TF TG TH TJ TK TL TM TN TO TR TT TV TW TZ UA UG UM US UY UZ VA VC VE VG VI VN VU WF WS YE YT ZA ZM ZW".split(' ');
export const now = () => Math.floor(Date.now() / 1000);
function check(value: unknown, reason = "invalid"): asserts value {
  if (!value) throw new Error(reason);
}
function object(value: unknown): asserts value is Record<string, unknown> {
  check(value && typeof value === "object" && !Array.isArray(value));
}

export function service(apiFetch: Fetch): Call {
  return async (operation, data) => {
    const response = await apiFetch("/v1/nni/assets/c2c", {
      method: "POST", cache: "no-store", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ operation, data }),
    });
    const result = await response.json();
    if (!response.ok || result?.ok !== true || !result.data) {
      throw new Error(String(result?.error || "node_unavailable").replace(/^nni_c2c_/, ""));
    }
    return result.data;
  };
}
export function problem(e: unknown, t: Translate) {
  switch (e instanceof Error ? e.message : "") {
    case "unbound": return t("请先绑定并启用资产账户。", "Bind and activate the asset account first.");
    case "signature": return t("私钥与当前账户不匹配。", "The private key does not match this account.");
    case "expired": return t("信息已过期或系统时间有误，请刷新。", "Check the clock and refresh expired listings.");
    case "limit": return t("最多同时发布 10 条，请先下架旧信息。", "Remove a listing before adding more. The limit is 10.");
    case "insufficient_balance": return t("可售余额不足，请刷新后调整数量。", "Refresh the available balance and reduce the quantity.");
    case "unavailable": return t("信息已下架或过期，请刷新。", "This listing was removed or expired. Refresh the list.");
    case "quantity": return t("数量和单价须大于零，最多 8 位小数，总额至少 0.01。", "Use positive values with up to 8 decimal places and a total of at least 0.01.");
    case "place": return t("请核对国家、城市及地区名称，不要填详细地址。", "Check country and city. Omit street addresses.");
    case "contact": return t("请核对联系方式及类型。", "Check the contact type and details.");
    case "recipient": return t("请填写买家的有效资产公钥，不能转给自己。", "Enter a valid buyer key different from yours.");
    case "invalid": return t("信息或签名校验失败，请核对后重试。", "Check the details and signature, then try again.");
    default: return t("暂时无法连接资产服务。请刷新列表，核对状态后重试。", "Asset service unavailable. Refresh to check the listing before retrying.");
  }
}

function units(value: unknown, zero = false): string {
  check(typeof value === "string" && /^(0|[1-9]\d{0,18})$/.test(value)
    && (zero || value !== "0") && BigInt(value) <= max, "quantity");
  return value;
}
export function scaled(text: string) {
  const [whole, fraction = ""] = text.trim().split(".");
  check(/^\d{1,11}(\.\d{1,8})?$/.test(text.trim()), "quantity");
  return units(BigInt(whole + fraction.padEnd(8, "0")).toString());
}
export function amount(raw: string) {
  const padded = units(raw, true).padStart(9, "0");
  return (padded.slice(0, -8) + "." + padded.slice(-8)).replace(/\.?0+$/, "");
}
export function total(p: Pick<Terms, "quantity" | "price">) {
  const cents = (BigInt(units(p.quantity)) * BigInt(units(p.price)) + 50000000000000n) / 100000000000000n;
  check(cents > 0n && cents <= max, "quantity");
  return String(cents / 100n) + "." + String(cents % 100n).padStart(2, "0");
}
export function capacity(data: unknown, owner: string) {
  object(data);
  check(data.owner === owner && owner);
  object(data.USD);
  return { available: units(data.USD.available_units, true), listed: units(data.USD.listed_units, true) };
}
export function area(input: Area, filter = false): Area {
  const { country, province, city, district } = input;
  if (filter && !country && !province && !city && !district) return emptyArea;
  check(countries.includes(country) && (filter || city), "place");
  for (const text of [province, city, district]) {
    check(typeof text === "string" && (!text || (text === text.trim() &&
      /^[\p{L}\p{M}\p{N} .’'()（）·-]{1,48}$/u.test(text) && /[\p{L}\p{N}]/u.test(text))), "place");
  }
  return { country, province, city, district };
}
function terms(p: Terms): Terms {
  check((p.side === "sell" || p.side === "buy") && p.asset === "USD" && (p.fiat === "USD" || p.fiat === "CNY"));
  total(p);
  return { side: p.side, asset: "USD", fiat: p.fiat, ...area(p), quantity: p.quantity, price: p.price };
}
function contact(p: Contact): Contact {
  check(typeof p.method === "string" && Object.hasOwn(methods, p.method) && typeof p.contact === "string"
    && methods[p.method].test(p.contact), "contact");
  return { method: p.method, contact: p.contact };
}
export function draft(input: Terms & Contact, available?: string) {
  const result = { ...terms(input), ...contact(input) };
  if (result.side === "sell") check(available && BigInt(result.quantity) <= BigInt(units(available, true)), "insufficient_balance");
  return result;
}
export function summary(p: Summary, time = now()): Summary {
  check(p && typeof p.id === "string" && /^[a-f0-9]{32}$/.test(p.id) && typeof p.owner === "string");
  const key = validateNniOwnerPublicKey(p.owner);
  check(key.ok && key.normalized === p.owner);
  const expires = Object.hasOwn(p, "expires") ? p.expires : p.at + day;
  check(Number.isSafeInteger(p.at) && Number.isSafeInteger(expires)
    && [day, 3 * day].includes(expires - p.at));
  check(p.at <= time + 300 && expires > time, "expired");
  return { id: p.id, owner: p.owner, at: p.at, expires, ...terms(p) };
}
export function listings(data: unknown, owner = "") {
  object(data);
  check(Array.isArray(data.items) && data.items.length <= 20);
  const items = data.items.map(row => summary(row));
  check(items.every(item => !owner || item.owner === owner));
  const next = data.next;
  check(next === null || (typeof next === "number" && Number.isSafeInteger(next) && next > 0));
  return { items, next: next as number | null };
}
export function verify(row: Summary, data: unknown, time = now()): Listing {
  object(data);
  const { payload, signature } = data;
  check(typeof payload === "string" && payload.length <= 1600 && typeof signature === "string" && /^[a-f0-9]{128}$/.test(signature));
  const p = JSON.parse(payload);
  check(JSON.stringify(p) === payload && p.action === "nni_c2c_publish" && p.v === domain.v
    && p.network === domain.network && p.cluster === domain.cluster);
  const parsed = summary(p, time);
  check(JSON.stringify(parsed) === JSON.stringify(summary(row, time)));
  check(secp256k1.verify(hexToBytes(signature), new TextEncoder().encode(payload),
    base58.decode(parsed.owner).slice(0, 33), { lowS: false }));
  return { ...parsed, ...contact(p) };
}
export async function detail(call: Call, row: Summary) {
  return verify(row, await call("detail", { id: row.id }));
}
export function sign(owner: string, secret: string, post: (Terms & Contact) | string, at = now()) {
  assertNniPrivateKeyOperationsAllowed();
  const base = { ...domain, owner, at };
  const data = typeof post === "string"
    ? { action: "nni_c2c_withdraw", ...base, id: post }
    : { action: "nni_c2c_publish", ...base, id: crypto.randomUUID().replaceAll("-", ""),
        expires: at + 3 * day, ...terms(post), ...contact(post) };
  check(/^[a-f0-9]{32}$/.test(data.id));
  const payload = JSON.stringify(data);
  try {
    const signed = signNniOwnerChallenge(secret.trim(), payload);
    check(signed.publicKey === owner);
    return { payload, signature: signed.signature };
  } catch { throw new Error("signature"); }
}
export async function sendSigned(call: Call, envelope: ReturnType<typeof sign>) {
  const post = JSON.parse(envelope.payload);
  const publish = post.action === "nni_c2c_publish";
  const reply = await call(publish ? "publish" : "withdraw", envelope);
  object(reply);
  check(reply.status === (publish ? "published" : "withdrawn") && reply.id === post.id && (!publish || reply.expires === post.expires));
}
export function payment(listing: Listing, owner: string, recipient: string): Payment {
  summary(listing);
  check(owner && (listing.side === "sell") === (listing.owner === owner), "recipient");
  const to = validateNniOwnerPublicKey(recipient);
  check(to.ok && to.normalized !== owner && (listing.side === "sell" || to.normalized === listing.owner), "recipient");
  return { listing, owner, recipient: to.normalized };
}
