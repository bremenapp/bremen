// The limit card's Change default account… (E49, core-issues 6): offered when
// the stopped account is its subscription's default and another account
// offers the same model, unless the stopped model was chosen for this task
// alone; picking an account answers with the new default.
import { all, click, draw, text } from "./support/dom";
import assert from "node:assert/strict";
import { test } from "node:test";
import { opened, pane, quiet, setup, taskView } from "./support/app";
import { field, home } from "./support/shell";
import { WaitSheet } from "../src/screens/WaitSheet";
import { popover } from "../src/ui/Chooser";

const model = (account: string, name = "sonnet") => ({ provider: "anthropic", account, product: "claude", model: name });
const offer = (account: string, name = "sonnet") => ({ model: model(account, name), effort: { kind: "model_defined" }, speeds: ["standard"], account_label: `${account}@example.com` });
const limit = (models: unknown[], chosen = false) => ({
  limit_question: { window: "five_hour", can_continue: false, role: "coding", model: model("a"), effort: { kind: "model_defined" },
    resets_ms: Date.now() + 3_600_000, reason: "limit", models, waiting: false, chosen_for_task: chosen },
});
const trigger = (root: HTMLElement) => all(root, "button").find((b) => text(b) === "Change default account…");

async function card(defaults: Record<string, string>, models: unknown[], chosen = false) {
  const host = quiet(setup());
  const app = await opened(host, home({ default_accounts: defaults }));
  app.openTask(1);
  await host.reply("open_task", taskView("auto", limit(models, chosen)));
  return { host, card: await draw(<WaitSheet task={pane(app)} />) };
}

test("Change default account lists the other accounts with the stopped model and answers with the pick", async () => {
  const { host, card: screen } = await card({ anthropic: "a" }, [offer("b"), offer("b", "haiku"), offer("c", "haiku")]);
  await click(trigger(screen));
  const open = popover.state.open;
  assert.equal(open?.sections[0]?.title, "Default anthropic account");
  assert.deepEqual(open?.sections[0]?.choices.map((c) => c.title), ["b@example.com"]);
  const choice = open!.sections[0]!.choices[0]!;
  assert.ok("pick" in choice);
  choice.pick();
  const sent = field(host.request("action"), "action") as Record<string, unknown>;
  assert.equal(sent.action, "answer_limit");
  assert.deepEqual(sent.choice, { choice: "default_account", account: "b" });
});

test("no Change default account when the stopped model was chosen for this task alone", async () => {
  const { card: screen } = await card({ anthropic: "a" }, [offer("b")], true);
  assert.equal(trigger(screen), undefined);
});

test("no Change default account when the stopped account is not the default or no account offers the model", async () => {
  for (const [defaults, models] of [[{ anthropic: "b" }, [offer("b")]], [{ anthropic: "a" }, [offer("b", "haiku")]]] as const) {
    const { card: screen } = await card(defaults, [...models]);
    assert.equal(trigger(screen), undefined);
  }
});
