import assert from "node:assert/strict";
import test from "node:test";

import {
  adminBusyLabel,
  adminHttpErrorMessage,
  adminStatusMessageClass,
  isExpiredSessionStatus,
} from "../src/admin.ts";

test("admin status tones map to green success, red error, and info styles", () => {
  assert.equal(
    adminStatusMessageClass({ tone: "success", text: "Updated" }),
    "msg ok",
  );
  assert.equal(
    adminStatusMessageClass({ tone: "error", text: "Failed" }),
    "msg err",
  );
  assert.equal(
    adminStatusMessageClass({ tone: "info", text: "Working…" }),
    "msg info",
  );
});

test("expired sessions and permission failures are reported clearly", () => {
  assert.equal(isExpiredSessionStatus(401), true);
  assert.equal(isExpiredSessionStatus(403), false);
  assert.match(adminHttpErrorMessage(401, "fallback"), /session expired/i);
  assert.match(adminHttpErrorMessage(403, "fallback"), /permission/i);
  assert.equal(
    adminHttpErrorMessage(500, "fallback", "database unavailable"),
    "database unavailable",
  );
  assert.equal(adminHttpErrorMessage(500, "fallback", "  "), "fallback");
});

test("busy labels cover every admin operation and reset state", () => {
  assert.match(adminBusyLabel("role"), /Updating role/);
  assert.match(adminBusyLabel("beatmap"), /beatmap status/);
  assert.match(adminBusyLabel("sync"), /Syncing/);
  assert.match(adminBusyLabel("reverify"), /Re-verifying/);
  assert.equal(adminBusyLabel(null), "");
});
