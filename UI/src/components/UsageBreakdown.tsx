type Usage = {
  input: number;
  plan_input?: number;
  verifier_input?: number;
  repair_input?: number;
  cached_input?: number;
  cache_measured?: number;
  measured: number;
  calls: number;
};

const valid = (n: unknown): n is number => typeof n === "number" && Number.isSafeInteger(n) && n >= 0;

export function UsageBreakdown({ usage: d, t }: {
  usage: Usage;
  t: (zh: string, en: string) => string;
}) {
  if (!valid(d.measured) || !d.measured || !valid(d.input) || !d.input ||
    !valid(d.plan_input) || !valid(d.verifier_input) || !valid(d.repair_input)) return null;
  const other = d.input - d.plan_input - d.verifier_input - d.repair_input;
  if (!valid(other)) return null;
  const rows = [
    [t("任务规划", "Planning"), d.plan_input, "bg-sky-600 dark:bg-sky-400"],
    [t("结果校验", "Verification"), d.verifier_input, "bg-violet-500 dark:bg-violet-400"],
    [t("计划修复", "Plan repair"), d.repair_input, "bg-amber-600 dark:bg-amber-400"],
    [t("其他调用", "Other calls"), other, "bg-slate-400 dark:bg-slate-500"],
  ] as const;
  return <section className="space-y-2 border-y border-current/10 py-4">
    <h4 className="font-semibold">{t("输入 Token 用在了哪里", "Input tokens by stage")}</h4>
    <div className="flex h-2 overflow-hidden rounded-full" aria-hidden="true">
      {rows.map(([label, count, color]) => <span key={label} className={color} style={{width: (100 * count / d.input) + "%"}} />)}
    </div>
    <dl className="grid grid-cols-2 gap-3 sm:grid-cols-4">
      {rows.map(([label, count, color]) => <div key={label}>
        <dt className="flex items-center gap-1.5 text-xs">
          <span className={"h-2 w-2 shrink-0 rounded-full " + color} aria-hidden="true" />{label}
        </dt>
        <dd className="break-words font-medium tabular-nums">{count.toLocaleString()} · {(100 * count / d.input).toFixed(1)}%</dd>
      </div>)}
    </dl>
    {d.measured < d.calls && <p className="text-xs opacity-80">{t("只统计有输入用量记录的请求。", "Only calls with reported input usage are included.")}</p>}
    {valid(d.cached_input) && d.cached_input <= d.input && valid(d.cache_measured) && d.cache_measured > 0 && d.cache_measured <= d.measured &&
      <p className="text-xs opacity-80">{t("其中已缓存的输入 Token", "Cached input tokens included above")} {d.cached_input.toLocaleString()} · {t("提供缓存数据的请求", "Calls reporting cache usage")} {d.cache_measured} / {d.calls}</p>}
  </section>;
}
