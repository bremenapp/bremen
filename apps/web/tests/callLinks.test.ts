import assert from "node:assert/strict";
import { test } from "node:test";
import MarkdownIt from "markdown-it";
import { citationsIn, citedAttempt, citedCall } from "../src/app/callLinks";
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

test("the Lead's Markdown link keeps its href, so the rendered text cites the call", () => {
  const html = new MarkdownIt({ html: false, linkify: true, breaks: true })
    .render("[Coding ran the tests](#call-42) and [Review checked them](#call-7).");
  assert.deepEqual(citationsIn(html), [42, 7]);
  assert.equal(citationsIn("<p>attempt 42</p>"), citationsIn("<p>none</p>"));
});

test("a cited call opens its own entry, and a direct reply opens the call it answers", () => {
  const items = [call("a", 3, "Coding", [9]), call("b", 5, "Review")];
  assert.deepEqual(citedCall(items, 3), { entry: "a", role: "Coding" });
  assert.deepEqual(citedCall(items, 9), { entry: "a", role: "Coding" });
  assert.deepEqual(citedCall(items, 5), { entry: "b", role: "Review" });
  // Another task's call, or one not loaded, names nothing here.
  assert.equal(citedCall(items, 4), null);
});

test("a link within the page never leaves the app; a cited call opens through the pane", async () => {
  const opened: number[] = [];
  const calls: CallLinks = { role: () => "Coding", open: (attempt) => opened.push(attempt) };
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
  assert.ok(click("#call-x"));
  assert.ok(click("#section"));
  await settle();
  assert.deepEqual(opened, [42]);
  assert.equal(shell.calls.filter((c) => c.cmd === "open_url").length, 0);
  assert.ok(click("https://example.com/"));
  await settle();
  assert.equal(shell.calls.filter((c) => c.cmd === "open_url").length, 1);
});
