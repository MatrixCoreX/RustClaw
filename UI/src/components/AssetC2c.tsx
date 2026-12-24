import { ArrowLeft, ChevronRight, Copy, MapPin, Plus, RefreshCw, ShieldCheck } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  amount, area, detail, emptyArea, listings, now, payment, problem, total,
  type Area, type Call, type Listing, type Payment, type Summary, type Translate,
} from "../lib/asset-c2c";
import { formatNniOwnerPublicKey, nniPrivateKeyOperationsAllowed } from "../lib/nni-owner-public-key";
import { AssetC2cArea, countryNames } from "./AssetC2cArea";
import { AssetC2cPost, AssetC2cSignature, input, methodName, note, primary, secondary, warning } from "./AssetC2cPost";

type Props = {
  t: Translate; owner: string; call: Call; onBack: () => void; onPayment: (value: Payment) => void;
};
const place = (row: Area, names: Map<string, string>) =>
  [...new Set([names.get(row.country), row.province, row.city, row.district].filter(Boolean))].join(" · ");
const date = (seconds: number, t: Translate) => new Date(seconds * 1000).toLocaleString(t("zh-CN","en-US"),
  { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });

function Quote({ row, t, names }: { row: Summary; t: Translate; names: Map<string, string> }) {
  const sell = row.side === "sell";
  return <div className="grid min-w-0 flex-1 gap-2 text-left sm:grid-cols-[1fr_auto] sm:gap-5">
    <div className="min-w-0 space-y-2">
      <div className="flex flex-wrap items-center gap-2">
        <span className={"rounded-md border px-2.5 py-1 text-xs font-bold " + (sell
          ? "border-[var(--theme-warning-border)] bg-[var(--theme-warning-bg)] text-[var(--theme-warning-text)]"
          : "border-[var(--theme-secondary-btn-border)] bg-[var(--theme-secondary-btn-bg)] text-[var(--theme-secondary-btn-text)]")}>
          {sell ? t("出售", "For sale") : t("求购", "Wanted")}
        </span>
        <span className="break-all text-lg font-semibold tabular-nums">{amount(row.quantity)} USD</span>
      </div>
      <div className="flex items-center gap-1 [overflow-wrap:anywhere] text-xs text-[var(--theme-text-muted)]">
        <MapPin className="size-3.5 shrink-0" />{place(row, names)}
      </div>
    </div>
    <div className="space-y-1 tabular-nums sm:text-right">
      <p className="break-all font-semibold">{amount(row.price)} {row.fiat} / USD</p>
      <p className={note}>{t("合计", "Total")} {total(row)} {row.fiat}</p>
      <p className="text-xs text-[var(--theme-text-muted)]">{t("到期", "Expires")} · {date(row.expires,t)}</p>
    </div>
  </div>;
}

function Details({ row, t, owner, call, onDone, onBack, onPayment }: Props & { row: Listing; onDone: () => void }) {
  const [removing, setRemoving] = useState(false);
  const [recipient, setRecipient] = useState("");
  const [paid, setPaid] = useState(false);
  const [error, setError] = useState("");
  const [copied, setCopied] = useState("");
  const [busy, setBusy] = useState(false);
  const active = useRef(true);
  useEffect(() => { active.current = true; return () => { active.current = false; }; }, []);
  const mine = row.owner === owner;
  const seller = (row.side === "sell") === mine;
  const allowed = !!owner && nniPrivateKeyOperationsAllowed();
  const copy = async (text: string) => {
    try { await navigator.clipboard.writeText(text); setCopied(text); }
    catch { setError(t("复制失败，请手动复制。","Select the text and copy manually.")); }
  };
  const prepare = async () => {
    if (!paid || busy || !seller || !allowed) return;
    setBusy(true);
    setError("");
    try {
      const value = payment(row, owner, mine ? recipient : row.owner);
      const fresh = await detail(call, row);
      if (fresh.contact !== row.contact || fresh.method !== row.method) throw new Error("invalid");
      if (active.current) onPayment(value);
    } catch (e) { setError(problem(e, t)); }
    finally { setBusy(false); }
  };
  return <div className="mx-auto max-w-2xl space-y-5 p-4 sm:p-6">
    <button type="button" className={secondary} disabled={busy} onClick={onBack}><ArrowLeft className="size-4"/>{t("返回列表","Back to listings")}</button>
    <Quote row={row} t={t} names={countryNames(t)} />
    <div className="space-y-3 border-t border-[var(--theme-border)] pt-4">
      <p className="flex items-center gap-1.5 text-[var(--theme-icon-accent-color)]"><ShieldCheck className="size-4" />{t("已核对发布签名", "Listing signature verified")}</p>
      <p className={note}>{t("发布人资产公钥", "Poster’s asset public key")}</p>
      <p className="break-all font-mono text-xs">{formatNniOwnerPublicKey(row.owner)}</p>
      <div className="flex flex-wrap items-center gap-2">
        <span className="break-all">{methodName(row.method,t)} · {row.contact}</span>
        <button type="button" className={secondary} onClick={() => copy(row.contact)}><Copy className="size-4"/>
          {copied === row.contact ? t("已复制","Copied") : t("复制联系方式","Copy contact")}</button>
      </div>
    </div>
    {removing ? <AssetC2cSignature t={t} call={call} owner={owner} onDone={onDone} onCancel={() => setRemoving(false)} post={row.id} />
      : <>
        {seller && allowed ? <div className="space-y-3 rounded-xl border border-[var(--theme-border)] p-4">
          <h4 className="font-semibold">{t("当面应收", "Payment due")} · {total(row)} {row.fiat}</h4>
          {mine ? <label className="grid gap-2">{t("买家资产公钥","Buyer’s asset public key")}
            <input className={input} placeholder="PUB_K1_…" autoComplete="off" value={recipient} disabled={busy}
              onChange={e => { setRecipient(e.target.value); setPaid(false); }} />
            <span className={note}>{t("转账成功后会申请下架这条卖单。", "A successful transfer also requests removal of this sale.")}</span>
          </label> : <p className={note}>{t("收款账户为上方求购人的资产公钥。", "The receiving key is the buyer’s public key above.")}</p>}
          <label className="flex items-start gap-2 leading-6">
            <input type="checkbox" className="mt-1 size-4 shrink-0" disabled={busy} checked={paid} onChange={e => setPaid(e.target.checked)} />
            {t("我已当面收齐款项，并与买家核对了收款公钥。", "I received full payment in person and checked the key with the buyer.")}
          </label>
          <button type="button" className={primary} disabled={busy || !paid} onClick={prepare}>{t("核对转账", "Review transfer")}</button>
        </div> : !seller && owner ? <>
          <p className={note}>{t("请在公共场所当面交易，勿提前付款。", "Meet in a public place. Never pay in advance.")}</p>
          <p className="break-all font-mono text-xs">{formatNniOwnerPublicKey(owner)}</p>
          <button type="button" className={secondary} onClick={() => copy(formatNniOwnerPublicKey(owner))}>
            {copied === formatNniOwnerPublicKey(owner) ? t("已复制","Copied") : t("复制我的收款公钥", "Copy my receiving key")}</button>
        </> : null}
        {mine && allowed && <button type="button" className={secondary} disabled={busy} onClick={() => setRemoving(true)}>{t("下架信息", "Remove listing")}</button>}
      </>}
    {error && <p role="alert" className={warning}>{error}</p>}
  </div>;
}

export function AssetC2c(props: Props) {
  const { t, call, owner, onBack } = props;
  const names = useMemo(() => countryNames(t), [t]);
  const [mine, setMine] = useState(false);
  const [fiat, setFiat] = useState("");
  const [region, setRegion] = useState(emptyArea);
  const [filter, setFilter] = useState<Area | null>(null);
  const [items, setItems] = useState<Summary[]>([]);
  const [next, setNext] = useState<number | null>(null);
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState("");
  const [message, setMessage] = useState("");
  const [posting, setPosting] = useState(false);
  const [selected, setSelected] = useState<Listing | null>(null);
  const [revision, setRevision] = useState(0);
  const [clock, setClock] = useState(now);
  const seq = useRef(0);
  const allowed = !!owner && nniPrivateKeyOperationsAllowed();
  const refresh = () => setRevision(n => n + 1);
  async function load(more = false) {
    const id = ++seq.current;
    setBusy(true);
    setError("");
    if (!more) { setNext(null); setItems([]); }
    try {
      const params = mine ? { owner } : Object.fromEntries(Object.entries({ ...region, fiat }).filter(([,v]) => v));
      const data = listings(await call("list", { asset: "USD", ...params, ...(more && next ? { before: next } : {}) }), mine ? owner : "");
      if (seq.current !== id) return;
      setItems(old => more ? [...old, ...data.items.filter(v => !old.some(i => i.id === v.id))] : data.items);
      setNext(data.next);
    } catch (e) { if (seq.current === id) setError(problem(e,t)); }
    finally { if (seq.current === id) setBusy(false); }
  }
  useEffect(() => {
    if (posting || selected) return;
    setClock(now());
    void load();
    const timer = window.setInterval(() => setClock(now()), 15000);
    return () => { ++seq.current; window.clearInterval(timer); };
  }, [owner, call, mine, region, fiat, revision, posting, selected]);
  const open = async (row: Summary) => {
    const id = ++seq.current;
    setBusy(true);
    setError("");
    setMessage("");
    try {
      const result = await detail(call, row);
      if (id === seq.current) setSelected(result);
    } catch (e) { if (id === seq.current) setError(problem(e, t)); }
    finally { if (id === seq.current) setBusy(false); }
  };
  const visible = items.filter(row => row.expires > clock);
  if (posting) return <AssetC2cPost {...props} initial={region} onCancel={() => setPosting(false)}
    onDone={() => { setPosting(false); setMine(true); setMessage(t("已发布，3 天后到期。","Published for 3 days.")); }} />;
  if (selected) return <Details {...props} row={selected} onBack={() => setSelected(null)}
    onDone={() => { setSelected(null); setMessage(t("已下架。","Listing removed.")); }} />;
  return <div className="space-y-4 p-4 sm:p-6">
    <div className="flex flex-wrap items-center justify-between gap-3">
      <button type="button" className={secondary} onClick={onBack}><ArrowLeft className="size-4"/>{t("资产总览","Asset overview")}</button>
      <button type="button" className={primary} disabled={!allowed || busy} onClick={() => { setPosting(true); setMessage(""); }}>
        <Plus className="size-4"/>{t("发布信息","New listing")}</button>
    </div>
    <div className="space-y-1">
      <h2 className="text-xl font-semibold">{t("C2C 交易","C2C Trading")}</h2>
      <p className={note}>{t("交易账户 USD，用人民币或美元当面结算。平台不托管资金，卖家核实到账后手动转账。",
        "Trade account USD in person for CNY or USD. No escrow. Sellers transfer only after verifying payment.")}</p>
      {!allowed && <p className={note}>{owner ? t("请通过 HTTPS 或本机访问后签名。","Sign over HTTPS or localhost.")
        : t("可浏览公开信息。发布前请先绑定持有私钥的账户。","Browse public listings. Bind an account with its private key to post.")}</p>}
    </div>
    <div className="flex flex-wrap items-center gap-2">
      {[false,true].map(value => <button type="button" key={String(value)} disabled={value && !owner}
        aria-pressed={mine === value} className={mine === value ? primary : secondary}
        onClick={() => { setMine(value); setFilter(null); setMessage(""); }}>{value ? t("我的发布","My posts") : t("最新发布","Latest listings")}</button>)}
      {!mine && <>
        <select className="theme-input max-w-full sm:w-auto" aria-label={t("结算货币", "Currency")} value={fiat} onChange={e => setFiat(e.target.value)}>
          <option value="">{t("全部货币","All currencies")}</option>
          <option value="CNY">{t("人民币","Yuan")} (CNY)</option><option value="USD">{t("美元","US dollars")} (USD)</option>
        </select>
        <button type="button" aria-expanded={!!filter} className={secondary + " max-w-full whitespace-normal [overflow-wrap:anywhere]"} onClick={() => setFilter(filter ? null : region)}>
          <MapPin className="size-4 shrink-0"/><span className="min-w-0 truncate">{place(region, names) || t("全部地区","All areas")}</span></button>
      </>}
      <button type="button" className={secondary + " sm:ml-auto"} disabled={busy} onClick={refresh}>
        <RefreshCw className={"size-4 " + (busy ? "animate-spin" : "")}/>{t("刷新","Refresh")}</button>
    </div>
    {filter && <div className="space-y-4 rounded-xl border border-[var(--theme-border)] p-4">
      <AssetC2cArea t={t} value={filter} onChange={setFilter} filter />
      <div className="flex flex-wrap gap-2">
        <button type="button" className={primary} onClick={() => {
          try { setRegion(area(filter,true)); setFilter(null); } catch (e) { setError(problem(e,t)); }
        }}>{t("应用筛选","Apply filters")}</button>
        <button type="button" className={secondary} onClick={() => { setRegion(emptyArea); setFilter(null); }}>{t("查看全部地区","All areas")}</button>
      </div>
    </div>}
    {message && <p role="status">{message}</p>}
    {error && <p role="alert" className={warning}>{error}</p>}
    <div className="divide-y divide-[var(--theme-border)] border-y border-[var(--theme-border)]" aria-busy={busy}>
      {visible.map(row => <button key={row.id} type="button" disabled={busy} onClick={() => open(row)}
        className="flex w-full items-center gap-3 px-1 py-4 hover:bg-[var(--theme-secondary-btn-bg)] sm:px-3">
        <Quote row={row} t={t} names={names} />
        <span className="hidden text-sm text-[var(--theme-icon-accent-color)] md:block">
          {row.owner === owner ? t("管理","Manage") : t("查看详情","View details")}</span>
        <ChevronRight className="size-4 shrink-0" />
      </button>)}
      {!visible.length && !error && <p role="status" className={note + " py-8 text-center"}>
        {busy ? t("正在查询…","Loading…") : mine ? t("还没有发布信息。","No active listings.") : t("暂无符合条件的信息，请调整筛选或发布信息。","No matches. Change filters or add a listing.")}</p>}
    </div>
    {next && <button type="button" className={secondary} disabled={busy} onClick={() => load(true)}>{t("加载更多","Load more")}</button>}
  </div>;
}
