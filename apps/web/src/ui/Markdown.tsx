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

// Text kept by key, the least recently used leaving first once the characters
// kept (keys and values) pass the bound.
class Recent {
  private entries = new Map<string, string>();
  private size = 0;
  constructor(private readonly limit: number) {}
  get(key: string): string | undefined {
    const hit = this.entries.get(key);
    if (hit !== undefined) {
      this.entries.delete(key);
      this.entries.set(key, hit);
    }
    return hit;
  }
  set(key: string, value: string): void {
    const size = key.length + value.length;
    if (size > this.limit) return;
    for (const [oldKey, oldValue] of this.entries) {
      if (this.size + size <= this.limit) break;
      this.entries.delete(oldKey);
      this.size -= oldKey.length + oldValue.length;
    }
    this.entries.set(key, value);
    this.size += size;
  }
}

// A streaming reply is parsed again with every chunk, but its finished code
// blocks stay the same, so their highlighting is kept: it is most of the work.
// The block still being written runs to the end of the text and changes with
// every chunk, so it is not kept.
// Product decision: 500,000 characters of code and HTML, about 1 to 2 MB.
const highlighted = new Recent(500_000);
let streamingText: string | null = null;
const highlight = (code: string, language: string): string => {
  if (!language || !hljs.getLanguage(language)) return "";
  const key = `${language}\n${code}`;
  const hit = highlighted.get(key);
  if (hit !== undefined) return hit;
  let html = "";
  try {
    html = hljs.highlight(code, { language, ignoreIllegals: true }).value;
  } catch {
    // Plain text, as markdown-it shows it.
  }
  if (streamingText === null || !streamingText.trimEnd().endsWith(code.trimEnd())) highlighted.set(key, html);
  return html;
};
const replies = new MarkdownIt({ html: false, linkify: true, breaks: true, highlight });
const documents = new MarkdownIt({ html: false, linkify: true, breaks: false, highlight });

// The visible words of each paragraph, heading, table cell or code block.
// Formatting can divide a word. Link destinations and fence labels add no
// text. Reading tokens keeps Find from highlighting code or loading images.
export function markdownText(source: string): string {
  // Successive keystrokes often search the same replies. Share the existing
  // memory budget with their HTML, keyed separately from both rendering modes.
  const key = "t" + source;
  const hit = rendered.get(key);
  if (hit !== undefined) return hit;
  const blocks: string[] = [];
  for (const token of replies.parse(source, {})) {
    if (token.type === "fence" || token.type === "code_block") blocks.push(token.content);
    if (token.type !== "inline") continue;
    let text = "";
    for (const child of token.children ?? []) {
      if (child.type === "text" || child.type === "code_inline") text += child.content;
      if (child.type === "softbreak" || child.type === "hardbreak") text += "\n";
    }
    blocks.push(text);
  }
  const result = blocks.join("\n");
  rendered.set(key, result);
  return result;
}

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
// Product decision: 2,000,000 characters of text and HTML, about 2 to 4 MB.
const rendered = new Recent(2_000_000);
export function renderMarkdown(text: string, keepLines: boolean, streaming: boolean): string {
  const parser = keepLines ? replies : documents;
  if (streaming) {
    streamingText = text;
    try {
      return parser.render(text);
    } finally {
      streamingText = null;
    }
  }
  const key = (keepLines ? "r" : "d") + text;
  const hit = rendered.get(key);
  if (hit !== undefined) return hit;
  const html = parser.render(text);
  rendered.set(key, html);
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
function linkPaths(element: HTMLElement, links: PathLinks | null): void {
  // The rendered HTML may stay the same while the workspace changes.
  for (const node of element.querySelectorAll<HTMLElement>(".path-link")) {
    const target = links?.match.target(node.textContent ?? "");
    if (target && target.path === node.dataset.path) continue;
    if (node.tagName === "CODE") {
      node.classList.remove("path-link");
      delete node.dataset.path;
      delete node.dataset.line;
    } else {
      node.replaceWith(...node.childNodes);
    }
  }
  if (!links) return;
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
    if (box.current && !streaming) linkPaths(box.current, links);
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
