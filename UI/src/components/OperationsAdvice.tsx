type Category = "budget" | "execution" | "provider" | "verification" | "unknown" | "waiting";
export type Causes = Partial<Record<Category, number>>;

export function OperationsAdvice({ causes, t, week }: {
  week?: boolean;
  causes?: Causes;
  t: (zh: string, en: string) => string;
}) {
  if (!causes) return null;
  const rows: [Category, string, string][] = [
    ["waiting", t("持续等待资源", "Waiting for resources"), t("检查可用内存和磁盘。任务会自动再试，无需重复提交。", "Check memory and disk space. These tasks retry automatically.")],
    ["budget", t("用量限制", "Usage limit"), t("检查模型用量和任务额度，必要时缩小任务范围。", "Review usage and task limits or narrow the request.")],
    ["provider", t("模型服务受限", "Model service issue"), t("检查服务状态、调用频率和剩余额度。", "Check service availability, request rate and quota.")],
    ["verification", t("结果未通过校验", "Result verification failed"), t("打开任务核对原始资料，补充缺失信息。", "Open the task, check the sources and add any missing details.")],
    ["execution", t("执行中断", "Execution interrupted"), t("检查任务中已经完成的步骤，确认后再继续。", "Review completed steps before continuing.")],
    ["unknown", t("原因待核对", "Needs review"), t("在任务管理中查看详情，重试前先确认已完成的操作。", "Open Tasks and check completed actions before retrying.")],
  ];
  const shown = rows.filter(([key]) => Number.isSafeInteger(causes[key]) && (causes[key] ?? 0) > 0);
  if (!shown.length) return null;
  return <section className="space-y-2">
    <h4 className="font-semibold">{week ? t("近 7 天任务排查建议", "Troubleshooting the past 7 days") : t("今日任务排查建议", "Today’s troubleshooting tips")}</h4>
    {shown.map(([key, title, tip]) => <div key={key}>
      <p className="font-medium">{title} · {causes[key]}</p>
      <p className="opacity-80">{tip}</p>
    </div>)}
  </section>;
}
