import { useState } from "react";
import ReactMarkdown from "react-markdown";
import type { AippTaskActivityItem, AippWorkbenchForm } from "../types/api";

type Translate = (zh: string, en: string) => string;
type WorkbenchCell = string | number;
type WorkbenchSection = { title: string; excerpt: string; analysis: string };
type WorkbenchResult = {
  summary?: string;
  columns?: string[];
  rows?: WorkbenchCell[][];
  sections?: WorkbenchSection[];
};
export type AippWorkbenchJob = AippTaskActivityItem & { analysis_source?: string };
const isCell = (cell: unknown): cell is WorkbenchCell => typeof cell === "string" || typeof cell === "number";

export function readWorkbenchPresentation(text: string): WorkbenchResult | null {
  const bounded = text.slice(0, 65_536).trim();
  const match = Array.from(bounded.matchAll(/\x60\x60\x60json\s*([\s\S]*?)\x60\x60\x60/gi)).at(-1);
  try {
    const raw = JSON.parse(match?.[1] ?? bounded) as WorkbenchResult | null;
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
    const summary = typeof raw.summary === "string" ? raw.summary.slice(0, 4_000) : undefined;
    const columns = Array.isArray(raw.columns) ? raw.columns : [];
    const validColumns = columns.length > 0 && columns.length <= 12 && columns.every(
      (value) => typeof value === "string" && value.trim().length > 0 && value.length <= 100,
    );
    const rows = Array.isArray(raw.rows) && validColumns ? raw.rows.slice(0, 100).filter(
      (row) => Array.isArray(row) && row.length === columns.length && row.every(isCell),
    ) : undefined;
    const sections = Array.isArray(raw.sections) ? raw.sections.slice(0, 40).filter((section) =>
      section && typeof section.title === "string" && typeof section.analysis === "string"
      && typeof section.excerpt === "string",
    ) : undefined;
    return summary || rows?.length || sections?.length
      ? { summary, columns: validColumns ? columns : undefined, rows, sections }
      : null;
  } catch {
    return null;
  }
}

function publicLink(cell: WorkbenchCell): string | null {
  if (typeof cell !== "string" || !/^https:\/\/\S+$/i.test(cell)) return null;
  try {
    const url = new URL(cell);
    return url.protocol === "https:" && !url.username && !url.password ? url.href : null;
  } catch {
    return null;
  }
}

function ResultTable({ columns, rows, t }: { columns: string[]; rows: WorkbenchCell[][]; t: Translate }) {
  const [sort, setSort] = useState<{ index: number; reverse: boolean } | null>(null);
  const ordered = sort ? [...rows].sort((left, right) => {
    const a = left[sort.index];
    const b = right[sort.index];
    const compared = typeof a === "number" && typeof b === "number"
      ? a - b
      : String(a).localeCompare(String(b), undefined, { numeric: true });
    return sort.reverse ? -compared : compared;
  }) : rows;
  return (
    <div className="overflow-x-auto">
      <table className="w-full border-collapse text-sm">
        <thead><tr>{columns.map((column, index) => (
          <th key={index} scope="col" aria-sort={sort?.index === index ? (sort.reverse ? "descending" : "ascending") : "none"}
            className="border-b border-[var(--theme-border)] p-2 text-start">
            <button type="button" title={t("按此列排序", "Sort by this column")}
              onClick={() => setSort((previous) => ({ index, reverse: previous?.index === index && !previous.reverse }))}>
              {column}{sort?.index === index ? (sort.reverse ? " ↓" : " ↑") : ""}
            </button>
          </th>
        ))}</tr></thead>
        <tbody>{ordered.map((row, rowIndex) => (
          <tr key={rowIndex}>{row.map((cell, index) => {
            const link = publicLink(cell);
            return <td key={index} className="border-b border-[var(--theme-border)] p-2 align-top [overflow-wrap:anywhere]">
              {link ? <a className="underline" href={link} target="_blank" rel="noreferrer noopener">{t("打开链接", "Open link")}</a> : cell}
            </td>;
          })}</tr>
        ))}</tbody>
      </table>
    </div>
  );
}

export function AippWorkbenchResult({ job, format, t }: {
  job: AippWorkbenchJob;
  format: AippWorkbenchForm["format"];
  t: Translate;
}) {
  const structured = readWorkbenchPresentation(job.result_text);
  const source = job.analysis_source;
  if (format === "sections" && source != null) {
    return (
      <div className="grid gap-4 lg:grid-cols-2">
        <section>
          <h4 className="font-semibold">{t("原文", "Source text")}</h4>
          <p className="mt-2 max-h-96 overflow-y-auto whitespace-pre-wrap break-words text-sm">{source}</p>
        </section>
        <section>
          <h4 className="font-semibold">{t("文案结构", "Copy structure")}</h4>
          {structured?.summary ? <p className="mt-2 text-sm">{structured.summary}</p> : null}
          {structured?.sections?.length ? <ol className="mt-3 space-y-3">{structured.sections.map((section, index) => (
            <li key={index} className="border-s-2 border-[var(--theme-border)] ps-3">
              <h5 className="font-medium">{section.title}</h5>
              {section.excerpt.trim() && source.includes(section.excerpt.trim()) ? (
                <blockquote className="my-1 whitespace-pre-wrap text-sm text-[var(--theme-text-muted)]">{section.excerpt.trim()}</blockquote>
              ) : null}
              <p className="whitespace-pre-wrap break-words text-sm">{section.analysis}</p>
            </li>
          ))}</ol> : <p className="mt-2 whitespace-pre-wrap break-words text-sm">{job.result_text}</p>}
        </section>
      </div>
    );
  }
  if (format === "table" && structured?.columns && structured.rows?.length) {
    return <div className="space-y-2">
      {structured.summary && <p className="whitespace-pre-wrap text-sm">{structured.summary}</p>}
      <ResultTable columns={structured.columns} rows={structured.rows} t={t} />
    </div>;
  }
  return <div className="space-y-2 break-words text-sm">
    <ReactMarkdown skipHtml components={{
      img: () => null,
      a: ({ href, children }) => {
        const link = publicLink(href ?? "");
        return link ? <a className="underline" href={link} target="_blank" rel="noreferrer noopener">{children}</a> : <span>{children}</span>;
      },
    }}>{job.result_text}</ReactMarkdown>
  </div>;
}
