import { useEffect, useRef, useState, type FormEvent } from "react";
import type { GitRemoteSetupPanelProps } from "./GitRemoteSetupPanel";

interface RelayProfile {
  public_url: string;
  host: string;
  ssh_port: number;
  username: string;
  forward_port: number;
  host_key: string;
}

interface RemoteAccessStatus {
  settings: { enabled: boolean; profile: RelayProfile | null };
  public_key: string | null;
  state: string;
  ssh_available: boolean;
}

const emptyProfile: RelayProfile = {
  public_url: "",
  host: "",
  ssh_port: 2224,
  username: "agent-relay",
  forward_port: 18078,
  host_key: "",
};

export function RemoteAccessPanel({ apiFetch, t }: Pick<GitRemoteSetupPanelProps, "apiFetch" | "t">) {
  const [status, setStatus] = useState<RemoteAccessStatus | null>(null);
  const [profile, setProfile] = useState<RelayProfile>(emptyProfile);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const path = "/v1/system/remote-access";
  const api = useRef(apiFetch);
  api.current = apiFetch;

  async function request(url: string, init?: RequestInit): Promise<RemoteAccessStatus> {
    const response = await api.current(url, init);
    const body: { data?: RemoteAccessStatus; error?: string } = await response.json();
    if (!response.ok || !body.data) throw new Error(body.error ?? "remote_access_unavailable");
    return body.data;
  }

  useEffect(() => {
    let mounted = true;
    let first = true;
    let timer: ReturnType<typeof setTimeout>;
    const refresh = async () => {
      try {
        const data = await request(path);
        if (!mounted) return;
        setStatus(data);
        if (first) {
          setProfile(data.settings.profile ?? emptyProfile);
          setError(null);
          first = false;
        }
      } catch {
        if (mounted && first) setError("remote_access_unavailable");
      } finally {
        if (mounted) timer = setTimeout(refresh, 4000);
      }
    };
    void refresh();
    return () => {
      mounted = false;
      clearTimeout(timer);
    };
  }, []);

  async function run(action: () => Promise<RemoteAccessStatus>) {
    setBusy(true);
    setError(null);
    try {
      setStatus(await action());
    } catch (e) {
      setError(e instanceof Error ? e.message : "remote_access_unavailable");
    } finally {
      setBusy(false);
    }
  }

  async function save(enabled: boolean, nextProfile: RelayProfile | null) {
    await run(() => request(path, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ enabled, profile: nextProfile }),
    }));
  }

  function saveProfile(event: FormEvent) {
    event.preventDefault();
    void save(status?.settings.enabled ?? false, {
      ...profile,
      public_url: profile.public_url.trim(),
      host: profile.host.trim(),
      username: profile.username.trim(),
      host_key: profile.host_key.trim(),
    });
  }

  const stateLabels: Record<string, string> = {
    disabled: t("已关闭", "Off"),
    closing: t("正在关闭", "Turning off"),
    connecting: t("正在连接", "Connecting"),
    connected: t("隧道已连接", "Tunnel connected"),
    retrying: t("连接失败，正在重试", "Connection failed. Retrying"),
    web_proxy_required: t("需要启用本机 Web 代理", "The local web proxy is required"),
    configuration_invalid: t("配置需要修复", "Configuration needs attention"),
  };
  const errorLabels: Record<string, string> = {
    remote_access_invalid_profile: t("请核对 HTTPS 地址、端口和服务器公钥。", "Check the HTTPS address, ports, and server public key."),
    remote_access_key_required: t("请先生成设备公钥，并添加到服务器。", "Generate a device public key and add it to the relay first."),
    remote_access_web_proxy_required: t("请先在 Web 访问中启用本机回环代理。", "Enable the local loopback proxy in Web Access first."),
    remote_access_save_failed: t("无法保存，请检查磁盘空间后重试。", "Could not save. Check free disk space and try again."),
    remote_access_key_generation_failed: t("无法生成设备公钥，请检查 OpenSSH 和磁盘空间。", "Could not generate a device key. Check OpenSSH and free disk space."),
  };
  const fields = [
    ["public_url", t("远程访问地址", "Remote access address"), "url", "https://remote.example.com"],
    ["host", t("服务器地址", "Relay host"), "text", "relay.example.com"],
    ["ssh_port", t("SSH 端口", "SSH port"), "number", "2224"],
    ["username", t("服务器账号", "Relay account"), "text", "agent-relay"],
    ["forward_port", t("服务器转发端口", "Relay forwarding port"), "number", "18078"],
    ["host_key", t("服务器公钥", "Server public key"), "text", "ssh-ed25519 …"],
  ] as const;
  const enabled = status?.settings.enabled === true;

  return (
    <section className="theme-panel space-y-5 p-4 sm:p-6">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h3 className="text-lg font-semibold">{t("这台设备的远程访问", "Remote access for this device")}</h3>
          <p className="mt-1 text-sm text-white/65">{t("远程访问仍使用这台设备的账号登录。", "Sign in remotely with an account on this device.")}</p>
        </div>
        <div className="flex items-center gap-3">
          <span role="status" className="text-sm text-white/75">{status ? stateLabels[status.state] : t("正在读取", "Loading")}</span>
          <button type="button" className={enabled ? "theme-secondary-btn" : "theme-accent-btn"}
            disabled={busy || !status || (!enabled && (!status.settings.profile || !status.public_key))}
            onClick={() => void save(!enabled, status?.settings.profile ?? null)}>
            {enabled ? t("关闭远程访问", "Turn off remote access") : t("开启远程访问", "Turn on remote access")}
          </button>
        </div>
      </div>
      {status?.state === "connected" && status.settings.profile ? (
        <a className="text-sm underline" href={status.settings.profile.public_url} target="_blank" rel="noopener noreferrer">
          {t("打开远程入口", "Open remote access")}
        </a>
      ) : null}
      {status && !status.ssh_available ? <p className="text-sm text-amber-300">{t("当前设备需要安装 OpenSSH 客户端。", "This device needs the OpenSSH client.")}</p> : null}
      {error ? <p role="alert" className="text-sm text-rose-300">{errorLabels[error] ?? t("暂时无法获取远程访问状态，请重试。", "Remote access is temporarily unavailable. Try again.")}</p> : null}
      <div className="space-y-2 border-t border-white/10 pt-4">
        <h4 className="font-semibold">{t("设备公钥", "Device public key")}</h4>
        <p className="text-sm text-white/65">{t("把设备公钥添加到自建服务器，然后填写服务器给出的连接信息。", "Add the device public key to your relay, then enter the connection details it provides.")}</p>
        {status?.public_key ? (
          <div className="flex flex-wrap items-center gap-2">
            <input aria-label={t("设备公钥", "Device public key")} className="theme-input min-w-0 flex-1 px-3 py-2 font-mono text-sm" readOnly value={status.public_key} />
            <button type="button" className="theme-secondary-btn" onClick={() => {
              if (status.public_key) void navigator.clipboard?.writeText(status.public_key).then(
                () => setCopied(true),
                () => setCopied(false),
              );
            }}>{copied ? t("已复制", "Copied") : t("复制公钥", "Copy public key")}</button>
          </div>
        ) : (
          <button type="button" className="theme-secondary-btn" disabled={busy || !status?.ssh_available}
            onClick={() => void run(() => request(`${path}/key`, { method: "POST" }))}>
            {t("生成设备公钥", "Generate device public key")}
          </button>
        )}
      </div>
      <form className="grid gap-3 border-t border-white/10 pt-4 sm:grid-cols-2" onSubmit={saveProfile}>
        {fields.map(([name, label, type, placeholder]) => (
          <label key={name} className="grid gap-1 text-sm">
            <span>{label}</span>
            <input className="theme-input px-3 py-2" required type={type} value={profile[name]} placeholder={placeholder}
              min={name === "forward_port" ? 1024 : 1} max={65535}
              onChange={(event) => {
                const value = type === "number" ? Number(event.target.value) : event.target.value;
                setProfile((previous) => ({ ...previous, [name]: value }));
              }} />
          </label>
        ))}
        <div className="sm:col-span-2">
          <button type="submit" className="theme-secondary-btn" disabled={busy || !status}>{t("保存连接设置", "Save connection settings")}</button>
        </div>
      </form>
    </section>
  );
}
