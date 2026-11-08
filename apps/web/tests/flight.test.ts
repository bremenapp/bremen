import assert from "node:assert/strict";
import { test } from "node:test";
import { fly, replyFlight } from "../src/app/flight";

test("a reply's flight name is a CSS identifier that only its text decides", () => {
  const name = replyFlight("Fix it — 다시 한 번\n\"quoted\"").viewTransitionName!;
  assert.match(name, /^reply-[0-9a-f]+$/);
  assert.equal(replyFlight("Fix it — 다시 한 번\n\"quoted\"").viewTransitionName, name);
  assert.notEqual(replyFlight("Fix it").viewTransitionName, name);
});

test("without view transitions the change applies at once", () => {
  let applied = 0;
  fly(() => applied++, () => true);
  assert.equal(applied, 1);
});
