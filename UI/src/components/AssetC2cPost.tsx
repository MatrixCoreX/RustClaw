import { useEffect, useRef, useState } from "react";
import {
  amount, capacity, draft, problem, scaled, sendSigned, sign, total,
  type Area, type Call, type Contact, type Terms, type Translate,
} from "../lib/asset-c2c";
import { AssetC2cArea, countryNames } from "./AssetC2cArea";
import { formatNniOwnerPublicKey } from "../lib/nni-owner-public-key";

type Props = { call: Call; t: Translate; owner: string; onDone: () => void; onCancel: () => void };
export const secondary = "theme-secondary-btn px-3 py-2 text-sm";
export const primary = "theme-accent-btn px-4 py-2 text-sm";
export const note = "text-sm leading-6 text-[var(--theme-text-muted)]";
export const warning = "rounded-lg border border-[var(--theme-warning-border)] bg-[var(--theme-warning-bg)] p-3 text-sm leading-6 text-[var(--theme-warning-text)]";
export const input = "theme-input min-w-0 w-full";
export const methodName = (key: Contact["method"], t: Translate) =>
  ({ wechat: t("微信", "WeChat"), phone: t("电话", "Phone"), telegram: "Telegram" })[key];

export function AssetC2cSignature({ t, call, owner, post, onDone, onCancel }: Props & { post: (Terms & Contact) | string }) {
  const [err, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [consent, setConsent] = useState(false);
  const field = useRef<HTMLInputElement>(null);
  const withdraw = typeof post === "string";
  async function confirm() {
    if (busy || !field.current || (!withdraw && !consent)) return;
    setBusy(true);
    setError("");
    try {
      const envelope = sign(owner, field.current.value, post);
      field.current.value = "";
      await sendSigned(call, envelope);
      onDone();
    } catch (error) {
      if (field.current) field.current.value = "";
      setError(problem(error, t));
    } finally { setBusy(false); }
  }
  return <div className="space-y-4 border-t border-[var(--theme-border)] pt-4">
    {withdraw ? <p className={warning}>{t("下架后，其他人将无法查看这条信息。下架不会转账。", "This hides the listing without transferring funds.")}</p>
      : <label className="flex items-start gap-2 leading-6">
        <input type="checkbox" className="mt-1 size-4 shrink-0" checked={consent} disabled={busy}
          onChange={e => setConsent(e.target.checked)} />
        {t("我同意公开联系方式、地区和资产公钥，最长 3 天。可随时下架。", "I agree to publish my contact, area and asset public key for up to 3 days. I can remove the listing anytime.")}
      </label>}
    <div className="break-all font-mono text-xs">{formatNniOwnerPublicKey(owner)}</div>
    <label className="grid gap-1.5">{t("资产私钥", "Asset private key")}
      <input ref={field} className={input} type="password" autoComplete="new-password" spellCheck={false} disabled={busy} />
      <span className={note}>{t("私钥只用于本次本地签名，不保存、不上传。", "The key signs this action locally. It is never saved or uploaded.")}</span>
    </label>
    {err && <p role="alert" className={warning}>{err}</p>}
    <div className="flex flex-wrap gap-2">
      <button type="button" className={secondary} disabled={busy} onClick={onCancel}>{t("返回", "Back")}</button>
      <button type="button" className={primary} disabled={busy || (!withdraw && !consent)} onClick={confirm}>
        {busy ? t("正在提交…", "Submitting…") : withdraw ? t("签名并下架", "Sign and remove") : t("签名并发布", "Sign and publish")}
      </button>
    </div>
  </div>;
}

export function AssetC2cPost(props: Props & { initial: Area }) {
  const { t, call, owner, onCancel, initial } = props;
  const [side, setSide] = useState<Terms["side"]>("sell");
  const [fiat, setFiat] = useState<Terms["fiat"]>("CNY");
  const [area, setArea] = useState(initial);
  const [quantity, setQuantity] = useState("");
  const [price, setPrice] = useState("");
  const [method, setMethod] = useState<Contact["method"]>("wechat");
  const [contact, setContact] = useState("");
  const [funds, setFunds] = useState<ReturnType<typeof capacity> | null>(null);
  const [refresh, setRefresh] = useState(0);
  const [err, setError] = useState("");
  const [review, setReview] = useState<Terms & Contact | null>(null);
  const sell = side === "sell";
  useEffect(() => {
    let active = true;
    setFunds(null);
    setError("");
    if (sell) void call("sellable", { owner }).then(data => {
      if (active) setFunds(capacity(data, owner));
    }).catch(e => { if (active) setError(problem(e, t)); });
    return () => { active = false; };
  }, [call, owner, refresh, sell, t]);
  let sum = "—";
  let tooMuch = false;
  try {
    const value = scaled(quantity);
    tooMuch = sell && !!funds && BigInt(value) > BigInt(funds.available);
    sum = total({ quantity: value, price: scaled(price) });
  } catch { /* Partial entries have no quote. */ }
  const preview = () => {
    try {
      const data = draft({ side, asset: "USD", fiat, ...area, contact: contact.trim(), method,
        quantity: scaled(quantity), price: scaled(price) }, funds?.available);
      setReview(data);
      setError("");
    } catch (e) { setError(problem(e, t)); }
  };
  return <div className="mx-auto max-w-3xl space-y-5 p-4 sm:p-6">
    <h3 className="text-lg font-semibold">{review ? t("核对发布信息", "Review listing") : t("发布信息", "New listing")}</h3>
    {review ? <>
      <div className="space-y-2 break-words rounded-xl border border-[var(--theme-border)] p-4">
        <p className="text-lg font-semibold">{sell ? t("出售", "For sale") : t("求购", "Wanted")} · {amount(review.quantity)} USD</p>
        <p>{t("每单位", "Per unit")} {amount(review.price)} {fiat} · {t("合计", "Total")} {sum} {fiat}</p>
        <p>{[...new Set([countryNames(t).get(area.country), area.province, area.city, area.district].filter(Boolean))].join(" · ")}</p>
        <p>{methodName(method, t)} · {review.contact}</p>
      </div>
      <AssetC2cSignature {...props} post={review} onCancel={() => setReview(null)} />
    </> : <>
      <p className={note}>{t("信息公开展示 3 天。双方自行联系，卖家确认收款后再转账。", "Listed publicly for 3 days. Arrange payment directly and verify receipt before transferring.")}</p>
      <div className="flex gap-2">
        {(["sell", "buy"] as const).map(k =>
          <button type="button" key={k} className={side === k ? primary : secondary} aria-pressed={side === k}
            onClick={() => setSide(k)}>{k === "sell" ? t("我要出售", "Sell USD") : t("我要求购", "Buy USD")}</button>)}
      </div>
      {sell && <div className="flex flex-wrap items-center justify-between gap-2">
        <span className={note}>{funds ? t("可出售 ", "Available ") + amount(funds.available) + " USD · " +
          t("已扣除在售 ", "Excludes listed ") + amount(funds.listed) + " USD" : err ? t("余额暂不可用", "Balance unavailable") : t("查询余额中…", "Checking balance…")}</span>
        <button type="button" className={secondary} onClick={() => setRefresh(n => n + 1)}>{t("刷新余额", "Refresh balance")}</button>
      </div>}
      <div className="grid gap-3 sm:grid-cols-3">
        <label className="grid min-w-0 gap-1.5">{t("数量 · 账户 USD", "Quantity · Account USD")}
          <input className={input} inputMode="decimal" placeholder="0.00" maxLength={20}
            value={quantity} onChange={e => setQuantity(e.target.value)} /></label>
        <label className="grid min-w-0 gap-1.5">{t("当面结算货币", "Payment currency")}
          <select className={input} value={fiat} onChange={e => setFiat(e.target.value as Terms["fiat"])}>
            <option value="CNY">{t("人民币", "Chinese yuan")} (CNY)</option>
            <option value="USD">{t("美元", "US dollars")} (USD)</option>
          </select></label>
        <label className="grid min-w-0 gap-1.5">{t("每单位价格", "Unit price")} · {fiat}
          <input className={input} inputMode="decimal" placeholder="0.00" maxLength={20}
            value={price} onChange={e => setPrice(e.target.value)} /></label>
      </div>
      {tooMuch && <p role="alert" className={warning}>{problem(new Error("insufficient_balance"), t)}</p>}
      <p className="break-all text-lg font-semibold tabular-nums">{sell ? t("当面应收", "To receive") : t("当面应付", "To pay")} · {sum} {fiat}</p>
      <AssetC2cArea t={t} value={area} onChange={setArea} />
      <div className="grid gap-3 sm:grid-cols-3">
        <label className="grid gap-1.5">{t("联系方式", "Contact type")}
          <select className={input} value={method} onChange={e => { setMethod(e.target.value as Contact["method"]); setContact(""); }}>
            {(["wechat","telegram","phone"] as const).map(k => <option key={k} value={k}>{methodName(k,t)}</option>)}
          </select></label>
        <label className="grid gap-1.5 sm:col-span-2">{t("公开联系方式", "Public contact")}
          <input className={input} value={contact} autoComplete="off" maxLength={80} onChange={e => setContact(e.target.value)} />
        </label>
      </div>
      {err && <p role="alert" className={warning}>{err}</p>}
      <div className="flex gap-2">
        <button type="button" className={secondary} onClick={onCancel}>{t("取消", "Cancel")}</button>
        <button type="button" className={primary} disabled={sell && (!funds || funds.available === "0" || tooMuch)}
          onClick={preview}>{t("下一步，核对信息", "Review listing")}</button>
      </div>
    </>}
  </div>;
}
