import { all, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, quiet, setup, taskView } from "./support/app";
import { home } from "./support/shell";
import { WaitSheet } from "../src/screens/WaitSheet";

const model = (account: string, name = "sonnet") => ({ provider: "anthropic", account, product: "claude", model: name });
const offer = (account: string, name = "sonnet") => ({ model: model(account, name), effort: { kind: "model_defined" }, speeds: ["standard"], account_label: `${account}@example.com` });
const limit = (models: unknown[]) => ({
  limit_question: { window: "five_hour", can_continue: false, role: "coding", model: model("a"), effort: { kind: "model_defined" },
    resets_ms: Date.now() + 3_600_000, reason: "limit", models, waiting: false },
});
const trigger = (root: HTMLElement) => all(root, "button").find((b) => text(b) === "Change default account…");

async function card(defaults: Record<string, string>, models: unknown[]) {
  const host = quiet(setup());
  const app = await opened(host, home({ default_accounts: defaults }));
  app.openTask(1);
  await host.reply("open_task", taskView("auto", limit(models)));
  return { host, card: await draw(<WaitSheet task={pane(app)} />) };
}

test("a usage limit never changes the default account, even when another account offers the same model", async () => {
  const { card: screen } = await card({ anthropic: "a" }, [offer("b")]);
  assert.equal(trigger(screen), undefined);
});
