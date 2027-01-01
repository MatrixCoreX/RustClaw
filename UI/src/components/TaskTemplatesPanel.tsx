import { useState } from "react";
import { appStorageKey } from "../lib/product-identity";
import { newRequestUuid } from "../lib/request-id";

type Template = { id: string; name: string; instruction: string };
type Translate = (zh: string, en: string) => string;
const marker = /\{\{\s*([\p{L}_][\p{L}\p{N}_-]{0,39})\s*\}\}/gu;
const MAX_TEMPLATES = 20;
const MAX_INSTRUCTION = 8_000;

function readTemplates(key: string): Template[] {
  try {
    const data: unknown = JSON.parse(localStorage.getItem(key) ?? "[]");
    return Array.isArray(data) ? data.filter((item): item is Template => item != null
      && typeof item.id === "string" && typeof item.name === "string" && item.name.length <= 80
      && typeof item.instruction === "string") : [];
  } catch {
    return [];
  }
}

export function TaskTemplatesPanel({ scope, recentSuccess, hasDraft, setDraft, t }: {
  scope: string;
  recentSuccess: string;
  hasDraft: boolean;
  setDraft: (text: string) => void;
  t: Translate;
}) {
  const key = appStorageKey(`ui.task-templates.v1.${scope}`);
  const [items, setItems] = useState(() => readTemplates(key));
  const [selected, setSelected] = useState("");
  const [name, setName] = useState("");
  const [instruction, setInstruction] = useState("");
  const [values, setValues] = useState<Record<string, string>>({});
  const [storageError, setStorageError] = useState(false);
  const variables = [...new Set(Array.from(instruction.matchAll(marker), match => match[1]))];

  function edit(item?: Template) {
    setSelected(item?.id ?? "");
    setName(item?.name ?? "");
    setInstruction(item?.instruction ?? "");
    setValues({});
  }

  function store(next: Template[]) {
    try {
      localStorage.setItem(key, JSON.stringify(next));
      setItems(next);
      setStorageError(false);
      return true;
    } catch {
      setStorageError(true);
      return false;
    }
  }

  function save() {
    const item = { id: selected || newRequestUuid(), name: name.trim(), instruction: instruction.trim() };
    const next = selected ? items.map(entry => entry.id === selected ? item : entry) : [...items, item];
    if (store(next)) setSelected(item.id);
  }

  function valueFor(variable: string) {
    return Object.prototype.hasOwnProperty.call(values, variable) ? values[variable] : "";
  }
  const tooLong = instruction.length > MAX_INSTRUCTION;
  const full = !selected && items.length >= MAX_TEMPLATES;
  const rendered = tooLong ? "" : instruction.replace(marker, (_, variable: string) => valueFor(variable).trim());
  return <details className="mb-2 max-h-64 overflow-y-auto rounded-lg border border-current/10 p-3 text-sm">
    <summary className="cursor-pointer font-medium">{t("任务模板", "Task templates")}</summary>
    <p className="my-2 opacity-75">{t(
      "模板保存在此浏览器。用 {{主题}} 标记每次要填写的内容，填好后可放入聊天输入框。",
      "Templates are saved in this browser. Use {{topic}} for values that change each time, then insert the filled template into chat.",
    )}</p>
    <div className="flex flex-wrap gap-2">
      <select className="theme-input min-w-32 flex-1" aria-label={t("选择模板", "Choose template")} value={selected}
        onChange={event => edit(items.find(item => item.id === event.target.value))}>
        <option value="">{t("新模板", "New template")}</option>
        {items.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}
      </select>
      {recentSuccess && <button type="button" className="theme-secondary-btn px-3 py-2"
        onClick={() => { edit(); setInstruction(recentSuccess); }}>
        {t("用最近成功任务起草", "Draft from latest successful task")}
      </button>}
    </div>
    <label className="my-2 block">{t("模板名称", "Template name")}
      <input className="theme-input mt-1 w-full" maxLength={80} value={name} onChange={event => setName(event.target.value)} />
    </label>
    <label className="my-2 block">{t("任务说明", "Task instructions")}
      <textarea className="theme-input mt-1 min-h-20 w-full" maxLength={MAX_INSTRUCTION}
        value={instruction} onChange={event => setInstruction(event.target.value)} />
    </label>
    {variables.slice(0, 10).map(variable => <label key={variable} className="my-2 block">{variable}
      <input className="theme-input mt-1 w-full" maxLength={1_000} value={valueFor(variable)}
        onChange={event => setValues(previous => ({ ...previous, [variable]: event.target.value }))} />
    </label>)}
    {full && <p role="status">{t("模板数量已达上限。可编辑已有模板，或删除不用的模板后再新建。", "Template limit reached. Edit a saved template or remove an unused one before adding another.")}</p>}
    {tooLong && <p role="alert">{t("请将任务说明缩短到 8,000 个字符以内。", "Shorten the instructions to 8,000 characters or fewer.")}</p>}
    {rendered.length > MAX_INSTRUCTION && <p role="alert">{t("填入变量后内容过长。请缩短到 8,000 个字符以内再插入。", "Shorten the filled template to 8,000 characters or fewer before inserting it.")}</p>}
    {variables.length > 10 && <p role="alert">{t("每个模板最多使用十个变量。", "Each template supports up to ten variables.")}</p>}
    <div className="mt-2 flex flex-wrap gap-2">
      <button type="button" className="theme-secondary-btn px-3 py-2" onClick={save}
        disabled={!name.trim() || !instruction.trim() || variables.length > 10 || tooLong || full}>
        {t("保存模板", "Save template")}
      </button>
      {selected && <button type="button" className="theme-secondary-btn px-3 py-2"
        onClick={() => { if (store(items.filter(item => item.id !== selected))) edit(); }}>
        {t("删除模板", "Delete template")}
      </button>}
      <button type="button" className="theme-secondary-btn px-3 py-2"
        disabled={hasDraft || !rendered.trim() || rendered.length > MAX_INSTRUCTION || variables.length > 10
          || variables.some(variable => !valueFor(variable).trim())}
        onClick={() => setDraft(rendered)}>
        {t("放入聊天输入框", "Insert into chat")}
      </button>
    </div>
    {hasDraft && <p className="mt-2 opacity-75">{t("清空或发送现有草稿后，可插入模板。", "Clear or send the current draft before inserting a template.")}</p>}
    {storageError && <p role="alert" className="mt-2">{t("浏览器无法保存模板。", "The browser could not save the template.")}</p>}
  </details>;
}
