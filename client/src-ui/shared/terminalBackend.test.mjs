import test from "node:test";
import assert from "node:assert/strict";

import { hasTerminalBackend } from "./terminalBackend.js";

test("termd-only backend uses capabilities.termd even when ttyd is false", () => {
  assert.equal(
    hasTerminalBackend({ backend: "termd", termd: true, ttyd: false, persistent: true }),
    true,
  );
  assert.equal(
    hasTerminalBackend({ backend: "termd", termd: false, ttyd: false, persistent: false }),
    false,
  );
  assert.equal(
    hasTerminalBackend({ backend: "termd", termd: false, ttyd: true, persistent: false }),
    false,
  );
});

test("legacy remote capabilities still accept ttyd or termd", () => {
  assert.equal(hasTerminalBackend({ backend: "tmux", termd: false, ttyd: true }), true);
  assert.equal(hasTerminalBackend({ backend: "direct", ttyd: true }), true);
  assert.equal(hasTerminalBackend({ backend: "direct", ttyd: false, termd: false }), false);
  assert.equal(hasTerminalBackend(null), false);
});
