import assert from "node:assert/strict";
import { test } from "node:test";
import MarkdownIt from "markdown-it";
import { citedAttempt, citedCalls, sameCalls } from "../src/app/callLinks";
import type { TrunkEntry } from "../src/app/thread";
import { openLinks, type CallLinks } from "../src/ui/Markdown";
import { installShell, settle } from "./support/shell";

const shell = installShell();
const render = { activity: [], work: {}, files: [], streaming: false } as never;
const branch = (attempt: number, role: string, replies: number[] = []): Record<string, unknown> => ({
  attemptID: attempt, title: "", role, symbol: "code", model: "m", provider: "p", state: "done", redo: 0, blocks: [],
  replies: replies.map((id) => ({ id, question: "q", attempts: [branch(id, role)] })),
});
const call = (id: string, attempt: number, role: string, replies: number[] = []): TrunkEntry => ({ id, ordinal: 0, revision: 1,
  firstRevision: 0, summaryText: null, render, value: { branch: { _0: branch(attempt, role, replies) } } } as never);

test("only #call-<digits> cites a call", () => {
  assert.equal(citedAttempt("#call-42"), 42);
  for (const href of [null, "", "#call-", "#call-4x", "#call--1", "#call-42/x", "call-42", "bremen://call/42", "#section"]) {
    assert.equal(citedAttempt(href), null, String(href));
  }
});

test("the Lead's Markdown link keeps its href, so the rendered link cites the call", () => {
  const html = new MarkdownIt({ html: false, linkify: true, breaks: true })
    .render("[Coding ran the tests](#call-42) and [Review checked them](#call-7).");
  const hrefs = [...html.matchAll(/href="([^"]*)"/g)].map((match) => citedAttempt(match[1]!));
  assert.deepEqual(hrefs, [42, 7]);
});

test("a cited call opens its own entry, and a direct reply opens the call it answers", () => {
  const items = [call("a", 3, "Coding", [9]), call("b", 5, "Review")];
  const calls = citedCalls(items);
  assert.deepEqual(calls.get(3), { entry: "a", role: "Coding" });
  assert.deepEqual(calls.get(9), { entry: "a", role: "Coding" });
  assert.deepEqual(calls.get(5), { entry: "b", role: "Review" });
  // Another task's call, or one not loaded, names nothing here.
  assert.equal(calls.get(4), undefined);
  // The pane sets its links again only when the loaded calls change.
  assert.ok(sameCalls(calls, citedCalls([...items])));
  assert.ok(!sameCalls(calls, citedCalls(items.slice(1))));
});

test("a link within the page never leaves the app; a cited call opens through the pane", async () => {
  const opened: number[] = [];
  const calls: CallLinks = { calls: citedCalls([call("a", 42, "Coding")]), open: (attempt) => opened.push(attempt) };
  const click = (href: string) => {
    const link = { getAttribute: () => href, href: `tauri://localhost/${href}` };
    let prevented = false;
    const event = { target: { closest: (selector: string) => (selector === "a[href]" ? link : null) }, preventDefault: () => { prevented = true; } };
    openLinks(event as never, null, calls);
    return prevented;
  };
  shell.commands.open_url = () => null;
  shell.calls.length = 0;
  assert.ok(click("#call-42"));
  assert.ok(click("#call-43"));
  assert.ok(click("#call-x"));
  assert.ok(click("#section"));
  await settle();
  // A well-formed id goes to the pane, loaded or not; the pane asks the core.
  assert.deepEqual(opened, [42, 43]);
  assert.equal(shell.calls.filter((c) => c.cmd === "open_url").length, 0);
  assert.ok(click("https://example.com/"));
  await settle();
  assert.equal(shell.calls.filter((c) => c.cmd === "open_url").length, 1);
});

test("a streaming reply's finished code blocks keep their highlighting from one chunk to the next", async () => {
  const { renderMarkdown } = await import("../src/ui/Markdown");
  const block = "```ts\nconst value = compute(1);\n```\n\n";
  const first = renderMarkdown(`${block}Then`, true, true);
  const next = renderMarkdown(`${block}Then more`, true, true);
  assert.match(first, /hljs-keyword/);
  assert.equal(next.slice(0, next.indexOf("<p>")), first.slice(0, first.indexOf("<p>")));
  // A finished reply shows exactly what its last chunk did.
  assert.equal(renderMarkdown(`${block}Then more`, true, false), next);
});

test("only the code block still being written is highlighted again as a reply streams", async () => {
  const { renderMarkdown } = await import("../src/ui/Markdown");
  const hljs = (await import("highlight.js/lib/core")).default;
  const original = hljs.highlight;
  let calls = 0;
  hljs.highlight = ((...args: Parameters<typeof original>) => {
    calls += 1;
    return original.apply(hljs, args);
  }) as typeof original;
  try {
    const finished = "```ts\nconst kept = streamTest(1);\n```\n\n";
    renderMarkdown(`${finished}\`\`\`ts\nconst open = `, true, true);
    assert.equal(calls, 2);
    renderMarkdown(`${finished}\`\`\`ts\nconst open = streamTest(2`, true, true);
    assert.equal(calls, 3, "the finished block came from the cache; the open one was not kept");
  } finally {
    hljs.highlight = original;
  }
});
