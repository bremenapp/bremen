// Model text as Markdown: headings, lists, quotes, code fences, tables and
// paragraphs with inline styling. Model output is untrusted, so raw HTML stays
// text; links open in the browser through the shell, never in the window.
// Model replies keep their line breaks; documents join wrapped lines.
import MarkdownIt from "markdown-it";
import hljs from "highlight.js/lib/core";
import bash from "highlight.js/lib/languages/bash";
import css from "highlight.js/lib/languages/css";
import diff from "highlight.js/lib/languages/diff";
import go from "highlight.js/lib/languages/go";
import java from "highlight.js/lib/languages/java";
import javascript from "highlight.js/lib/languages/javascript";
import json from "highlight.js/lib/languages/json";
import kotlin from "highlight.js/lib/languages/kotlin";
import markdown from "highlight.js/lib/languages/markdown";
import python from "highlight.js/lib/languages/python";
import rust from "highlight.js/lib/languages/rust";
import shell from "highlight.js/lib/languages/shell";
import sql from "highlight.js/lib/languages/sql";
import swift from "highlight.js/lib/languages/swift";
import typescript from "highlight.js/lib/languages/typescript";
import xml from "highlight.js/lib/languages/xml";
import yaml from "highlight.js/lib/languages/yaml";
import { memo } from "preact/compat";
import { native } from "../native/host";

for (const [name, language] of Object.entries({
  bash, css, diff, go, java, javascript, json, kotlin, markdown, python, rust, shell, sql, swift, typescript, xml, yaml,
})) {
  hljs.registerLanguage(name, language);
}
hljs.registerAliases(["sh", "zsh", "console"], { languageName: "bash" });
hljs.registerAliases(["js", "jsx", "mjs"], { languageName: "javascript" });
hljs.registerAliases(["ts", "tsx"], { languageName: "typescript" });
hljs.registerAliases(["html", "svg"], { languageName: "xml" });
hljs.registerAliases(["py"], { languageName: "python" });
hljs.registerAliases(["rs"], { languageName: "rust" });
hljs.registerAliases(["yml"], { languageName: "yaml" });

const highlight = (code: string, language: string): string => {
  if (!language || !hljs.getLanguage(language)) return "";
  try {
    return hljs.highlight(code, { language, ignoreIllegals: true }).value;
  } catch {
    return "";
  }
};
const replies = new MarkdownIt({ html: false, linkify: true, breaks: true, highlight });
const documents = new MarkdownIt({ html: false, linkify: true, breaks: false, highlight });
// Wide tables scroll sideways instead of widening the column.
// Code blocks carry a copy button, the same copy icon as everywhere else.
const COPY_ICON = '<svg class="icon" width="12" height="12" viewBox="0 0 16 16" aria-hidden="true"><path d="M5.5 5.5h7.2v8.2H5.5zM3.3 10.5V2.3h7.2" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/></svg>';
for (const parser of [replies, documents]) {
  parser.renderer.rules.table_open = () => '<div class="md-table"><table>';
  parser.renderer.rules.table_close = () => "</table></div>";
  const fence = parser.renderer.rules.fence!;
  parser.renderer.rules.fence = (...args) =>
    `<div class="md-code"><button type="button" class="tactile ghost copy-button md-copy" data-copy-code data-tip="Copy" aria-label="Copy code">${COPY_ICON}</button>${fence(...args)}</div>`;
}

// Finished text is cached, the least recently shown leaving first, so history
// renders once. Streaming text changes with every chunk and is never kept.
const cache = new Map<string, string>();
const CACHE_LIMIT = 400;
function renderMarkdown(text: string, keepLines: boolean, streaming: boolean): string {
  const parser = keepLines ? replies : documents;
  if (streaming) return parser.render(text);
  const key = (keepLines ? "r" : "d") + text;
  const hit = cache.get(key);
  if (hit !== undefined) {
    cache.delete(key);
    cache.set(key, hit);
    return hit;
  }
  const html = parser.render(text);
  if (cache.size >= CACHE_LIMIT) cache.delete(cache.keys().next().value!);
  cache.set(key, html);
  return html;
}

// Links in rendered text open in the browser; nothing navigates the window.
// A code block's button copies its code.
export function openLinks(event: MouseEvent): void {
  const target = event.target as Element | null;
  const copy = target?.closest?.("[data-copy-code]");
  if (copy) {
    const code = copy.parentElement?.querySelector("pre code")?.textContent ?? "";
    void native.copy(code.replace(/\n$/, ""));
    copy.setAttribute("data-tip", "Copied");
    setTimeout(() => copy.setAttribute("data-tip", "Copy"), 1500);
    return;
  }
  const link = target?.closest?.("a[href]");
  if (!link) return;
  event.preventDefault();
  void native.openURL((link as HTMLAnchorElement).href);
}

export const Markdown = memo(function Markdown({ text, keepLines = true, streaming = false, class: extra }: {
  text: string; keepLines?: boolean; streaming?: boolean; class?: string;
}) {
  return (
    <div
      class={`md selectable${extra ? ` ${extra}` : ""}`}
      onClick={openLinks}
      dangerouslySetInnerHTML={{ __html: renderMarkdown(text, keepLines, streaming) }}
    />
  );
});
