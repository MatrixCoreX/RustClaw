import type { BackgroundTickHealth } from "../types/api";

export function nniWorkerNotices(
  workers: BackgroundTickHealth[] | undefined,
  t: (zh: string, en: string) => string,
): { name: string; text: string }[] {
  const result = [];
  for (const worker of workers ?? []) {
    const { name, last_failure_age_seconds: age, last_success_age_seconds: success } = worker;
    if (name !== "nni_work_poll" && name !== "nni_heartbeat") continue;
    const label = name === "nni_heartbeat" ? t("心跳检查", "Heartbeat checks") : t("领取任务", "Task polling");
    const streak = worker.consecutive_failures ?? 0;
    if (worker.stalled) {
      result.push({ name, text: t(`${label}暂时没有响应，请检查服务状态。`, `${label} stopped responding. Check service health.`) });
    } else if (streak > 0) {
      result.push({ name, text: t(`${label}已连续失败 ${streak} 次。系统会自动重试，请检查网络和节点状态。`, `${label} failed ${streak} time(s) in a row. Automatic retries are active. Check the network and node.`) });
    } else if (worker.alive && age != null && age < 900 && success != null && success <= age) {
      const total = worker.failure_count ?? 0;
      result.push({ name, text: t(`${label}已恢复。服务启动后共失败 ${total} 次。`, `${label} recovered. Failures since startup: ${total}.`) });
    }
  }
  return result;
}
