// Sent message parts, clocks, token counts, model and task titles.
import assert from "node:assert/strict";
import { test } from "node:test";
import { ago, clock, countdown, duration, effortTitle, modelTitle, serverEndpoints, tokenCount } from "../src/app/format";
import { taskTitle } from "../src/app/text";
import { attachedMessage } from "../src/screens/thread/rows";

test("a sent message splits from the attachment list the host added", () => {
  const sent = attachedMessage("Fix this\n\nAttached files (saved local copies):\n"
    + `[{"name":"a b.png","path":"/data/attachments/1/x.png","sha256":"a"},{"name":"notes.txt","path":"/data/2.txt","sha256":"b"}]`);
  assert.equal(sent.body, "Fix this");
  assert.deepEqual(sent.files.map((f) => f.name), ["a b.png", "notes.txt"]);
  assert.equal(sent.files[0]?.path, "/data/attachments/1/x.png");
  assert.deepEqual(attachedMessage("Just words"), { body: "Just words", files: [] });
});

test("clocks, token counts and model names read as people say them", () => {
  assert.equal(clock(42_000), "0:42");
  assert.equal(clock(72_000), "1:12");
  assert.equal(clock(4_320_000), "1h 12m");
  assert.equal(clock(3_600_000), "1h");
  assert.equal(duration(700_000), "11m 40s");
  assert.equal(duration(1_500_000), "25m");
  assert.equal(countdown(2 * 86_400_000, 0), "2d");
  assert.equal(countdown(90 * 60_000, 0), "1h 30m");
  assert.equal(tokenCount(246_000), "246k");
  assert.equal(tokenCount(900), "900");
  assert.equal(tokenCount(1_500_000), "1.5M");
  assert.equal(modelTitle("claude-opus-5-5"), "Opus 5.5");
  assert.equal(modelTitle("claude-fable-5-1"), "Fable 5.1");
  assert.equal(modelTitle("gpt-6.1-sol"), "GPT-6.1 Sol");
  assert.equal(modelTitle("gpt-6-luna"), "GPT-6 Luna");
  assert.equal(modelTitle("gemini-pro"), "gemini-pro");
});

test("a request written with Markdown sections is named by its first line of prose", () => {
  assert.equal(taskTitle("## 목표\n작업 하나가 연 PR을 모두 보관한다.\n\n## 할 일"), "작업 하나가 연 PR을 모두 보관한다.");
  assert.equal(taskTitle("\n  결제 재시도 막기  \n자세히"), "결제 재시도 막기");
  assert.equal(taskTitle("# Release notes\n## Draft"), "Release notes");
  assert.equal(taskTitle("#123 회귀 확인"), "#123 회귀 확인");
});

test("a server shows the address a person opens", () => {
  assert.equal(serverEndpoints([{ address: "::", port: 8000 }]), "localhost:8000");
  assert.equal(serverEndpoints([{ address: "0.0.0.0", port: 3000 }, { address: "::", port: 3000 }]), "localhost:3000");
  assert.equal(serverEndpoints([{ address: "fe80::1", port: 80 }, { address: "10.0.0.2", port: 81 }]), "[fe80::1]:80, 10.0.0.2:81");
});

test("usage was last read when its newest window was", async () => {
  const { observedAt } = await import("../src/app/format");
  assert.equal(observedAt(undefined), null);
  assert.equal(observedAt({ windows: [] }), null);
  assert.equal(observedAt({ windows: [{ observed_ms: 5 }, { observed_ms: 9 }] }), 9);
});

test("effort levels read in lower case, as every model chip writes them", () => {
  assert.deepEqual(["low", "High", "max", "xhigh"].map(effortTitle), ["low", "high", "max", "xhigh"]);
});

test("ago reads how long since, in the largest whole unit", () => {
  const now = 10 * 86_400_000;
  assert.deepEqual([now - 30_000, now - 2 * 60_000, now - 3 * 3_600_000, now - 4 * 86_400_000].map((ms) => ago(ms, now)),
    ["just now", "2m ago", "3h ago", "4d ago"]);
});
