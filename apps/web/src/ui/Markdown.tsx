// Model text as Markdown: headings, lists, quotes, code fences, tables and
// paragraphs with inline styling. Model output is untrusted, so raw HTML stays
// text; links open in the browser through the shell, never in the window.
// Model replies keep their line breaks; documents join wrapped lines.
// A role call the Lead cites (app/callLinks.ts) opens in the pane instead.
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
import { createContext } from "preact";
import { memo } from "preact/compat";
import { useContext, useLayoutEffect, useRef } from "preact/hooks";
import { citedAttempt, type CitedCall } from "../app/callLinks";
import type { PathMatcher, PathTarget } from "../app/paths";
import { Store, useStore } from "../app/store";
import { native } from "../native/host";
import { lineWidth } from "./common";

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
const COPY_ICON = `<svg class="icon" width="12" height="12" viewBox="0 0 16 16" aria-hidden="true"><path d="M5.5 5.5h7.2v8.2H5.5zM3.3 10.5V2.3h7.2" fill="none" stroke="currentColor" stroke-width="${lineWidth(12)}" stroke-linecap="round" stroke-linejoin="round"/></svg>`;
for (const parser of [replies, documents]) {
  parser.renderer.rules.table_open = () => '<div class="md-table"><table>';
  parser.renderer.rules.table_close = () => "</table></div>";
  const fence = parser.renderer.rules.fence!;
  parser.renderer.rules.fence = (...args) =>
    `<div class="md-code copy-host"><button type="button" class="tactile ghost copy-button reveal corner" data-copy-code data-tip="Copy" aria-label="Copy code">${COPY_ICON}</button>${fence(...args)}</div>`;
}

// Finished text is cached, the least recently shown leaving first, so history
// renders once. Streaming text changes with every chunk and is never kept.
// The cache stays alive after its task closes, so it is bounded by size:
// highlighted code makes a reply's HTML several times its text.
const cache = new Map<string, string>();
// Characters of text and HTML kept, about 2 to 4 MB.
const CACHE_CHARACTERS = 2_000_000;
let cached = 0;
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
  const size = key.length + html.length;
  if (size > CACHE_CHARACTERS) return html;
  for (const [oldKey, oldHTML] of cache) {
    if (cached + size <= CACHE_CHARACTERS) break;
    cache.delete(oldKey);
    cached -= oldKey.length + oldHTML.length;
  }
  cache.set(key, html);
  cached += size;
  return html;
}

// Workspace file paths in rendered text become links once the task's files
// are known (app/paths.ts). Each task pane provides its own links and sets them
// when its file list changes, so text already drawn looks again only then.
export interface PathLinks {
  readonly match: PathMatcher;
  readonly open: (target: PathTarget) => void;
}
type PathLinksStore = Store<{ links: PathLinks | null }>;
const noLinks: PathLinksStore = new Store<{ links: PathLinks | null }>({ links: null });
export const PathLinksContext = createContext<PathLinksStore>(noLinks);

// Role calls the Lead cites. Each task pane provides its own: the loaded calls
// by attempt id, set when they change, and how to open a cited attempt.
export interface CallLinks {
  readonly calls: ReadonlyMap<number, CitedCall>;
  readonly open: (attempt: number) => void;
}
type CallLinksStore = Store<{ links: CallLinks | null }>;
const noCalls: CallLinksStore = new Store<{ links: CallLinks | null }>({ links: null });
export const CallLinksContext = createContext<CallLinksStore>(noCalls);

// A well-formed citation reads as a link, loaded or not: telling a call of
// this task from any other id would take a core read for every rendered link.
// A loaded call's tip names its role. Any other link within the page is text.
function markCalls(element: HTMLElement, links: CallLinks | null): void {
  for (const link of element.querySelectorAll<HTMLAnchorElement>('a[href^="#"]')) {
    const attempt = links ? citedAttempt(link.getAttribute("href")) : null;
    const call = attempt === null ? undefined : links?.calls.get(attempt);
    link.classList.toggle("call-missing", attempt === null);
    if (attempt === null) {
      link.removeAttribute("data-tip");
      link.removeAttribute("aria-description");
    } else {
      const tip = call ? `Open ${call.role}'s conversation` : "Open the role's conversation";
      link.setAttribute("data-tip", tip);
      link.setAttribute("aria-description", tip);
    }
  }
}

// Marks inline code that names a file, and wraps file paths in plain text.
// Code blocks and web links stay as they are.
function linkPaths(element: HTMLElement, links: PathLinks): void {
  const mark = (node: HTMLElement, target: PathTarget) => {
    node.classList.add("path-link");
    node.dataset.path = target.path;
    if (target.line !== null) node.dataset.line = String(target.line);
  };
  for (const code of element.querySelectorAll<HTMLElement>("code:not(pre code):not(.path-link)")) {
    const target = links.match.target(code.textContent ?? "");
    if (target) mark(code, target);
  }
  const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT, {
    acceptNode: (node) => node.parentElement?.closest("code, pre, a, .path-link") ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT,
  });
  const texts: Text[] = [];
  for (let node = walker.nextNode(); node; node = walker.nextNode()) texts.push(node as Text);
  for (const node of texts) {
    const found = links.match.find(node.data);
    for (const { start, end, target } of found.reverse()) {
      const after = node.splitText(start);
      after.splitText(end - start);
      const span = document.createElement("span");
      span.textContent = after.data;
      mark(span, target);
      after.replaceWith(span);
    }
  }
}

// Links in rendered text open in the browser; nothing navigates the window.
// A code block's button copies its code, and a file path or a cited call opens
// in the app. A link within the page, cited call or not, never leaves it.
export function openLinks(event: MouseEvent, links: PathLinks | null = null, calls: CallLinks | null = null): void {
  const target = event.target as Element | null;
  const path = target?.closest?.<HTMLElement>(".path-link");
  if (path?.dataset.path && links) {
    event.preventDefault();
    links.open({ path: path.dataset.path, line: path.dataset.line ? Number(path.dataset.line) : null });
    return;
  }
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
  const href = link.getAttribute("href") ?? "";
  if (href.startsWith("#")) {
    const attempt = citedAttempt(href);
    if (attempt !== null) calls?.open(attempt);
    return;
  }
  void native.openURL((link as HTMLAnchorElement).href);
}

export const Markdown = memo(function Markdown({ text, keepLines = true, streaming = false, class: extra }: {
  text: string; keepLines?: boolean; streaming?: boolean; class?: string;
}) {
  const box = useRef<HTMLDivElement>(null);
  const links = useStore(useContext(PathLinksContext), (p) => p.links);
  const calls = useContext(CallLinksContext);
  const html = renderMarkdown(text, keepLines, streaming);
  useLayoutEffect(() => {
    if (box.current && links && !streaming) linkPaths(box.current, links);
  }, [html, links, streaming]);
  // Cited calls mark again when the loaded calls change, without a redraw.
  useLayoutEffect(() => {
    const element = box.current;
    if (!element || streaming) return;
    const mark = () => markCalls(element, calls.state.links);
    mark();
    return calls.subscribe(mark);
  }, [html, streaming, calls]);
  return (
    <div
      ref={box}
      class={`md selectable${extra ? ` ${extra}` : ""}`}
      onClick={(event) => openLinks(event, links, calls.state.links)}
      dangerouslySetInnerHTML={{ __html: html }}
    />
  );
});
