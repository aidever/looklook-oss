import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import { buildSwarmCursors, detectSwarmItTrigger } from './swarmEasterEgg.js';

describe('detectSwarmItTrigger', () => {
  it('triggers when completing "swarm it" at end of input', () => {
    const res = detectSwarmItTrigger('swarm i', 'swarm it', 8);
    assert.deepEqual(res, { start: 0, end: 8, text: 'swarm it' });
  });

  it('is case-insensitive and supports leading text or CJK context', () => {
    assert.deepEqual(
      detectSwarmItTrigger('帮我 SWARM I', '帮我 SWARM IT', 11),
      { start: 3, end: 11, text: 'SWARM IT' },
    );
    assert.deepEqual(
      detectSwarmItTrigger('please swarm  i', 'please swarm  it', 16),
      { start: 7, end: 16, text: 'swarm  it' },
    );
  });

  it('does not trigger when backspacing back to "swarm it"', () => {
    assert.equal(detectSwarmItTrigger('swarm it!', 'swarm it', 8), null);
  });

  it('does not trigger on partial words or when typing past "swarm it"', () => {
    assert.equal(detectSwarmItTrigger('unswarm i', 'unswarm it', 10), null);
    assert.equal(detectSwarmItTrigger('swarm it', 'swarm item', 10), null);
    assert.equal(detectSwarmItTrigger('swarm it', 'swarm it ', 9), null);
    assert.equal(detectSwarmItTrigger('swarm iX', 'swarm itX', 8), null);
  });

  it('triggers again when typing a second "swarm it" later in the message', () => {
    const res = detectSwarmItTrigger('swarm it, then swarm i', 'swarm it, then swarm it', 23);
    assert.deepEqual(res, { start: 15, end: 23, text: 'swarm it' });
  });

  it('triggers when inserting "swarm it" in the middle of a multiline message', () => {
    const prev = 'line 1\nswarm i\nline 3';
    const next = 'line 1\nswarm it\nline 3';
    assert.deepEqual(
      detectSwarmItTrigger(prev, next, 15),
      { start: 7, end: 15, text: 'swarm it' },
    );
  });
});

describe('buildSwarmCursors', () => {
  it('builds 7 cursors (3 top, 4 bottom) converging around the word rect', () => {
    const wordRect = { left: 100, top: 200, width: 68, height: 22 };
    const caretPos = { x: 168, y: 200 };
    const cursors = buildSwarmCursors(wordRect, caretPos);

    assert.equal(cursors.length, 7);
    const top = cursors.filter((c) => c.row === 'top');
    const bottom = cursors.filter((c) => c.row === 'bottom');
    assert.equal(top.length, 3);
    assert.equal(bottom.length, 4);

    for (const c of top) {
      assert.ok(c.ay < wordRect.top, 'top cursor should arc above text');
      assert.ok(c.tx >= wordRect.left && c.tx <= wordRect.left + wordRect.width);
    }
    for (const c of bottom) {
      assert.ok(c.ay > wordRect.top + wordRect.height, 'bottom cursor should arc below text');
      assert.ok(c.tx >= wordRect.left && c.tx <= wordRect.left + wordRect.width);
    }
  });
});
