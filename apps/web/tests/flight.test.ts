import assert from "node:assert/strict";
import { test } from "node:test";
import { fly, landTeam, replyFlight, teamLanded } from "../src/app/flight";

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

test("an approved team's chip waits for its tiles to land, and only for the latest fall", async () => {
  let landOne!: () => void;
  landTeam(1, new Promise<void>((done) => { landOne = done; }));
  let landed = false;
  const waiting = teamLanded(1).then(() => { landed = true; });
  await Promise.resolve();
  assert.equal(landed, false);
  landOne();
  await waiting;
  assert.equal(landed, true);
  // A task with no fall, or one whose fall failed, names its team at once.
  landTeam(2, Promise.reject(new Error("no chip")));
  await teamLanded(2);
  await teamLanded(3);
});
