import assert from 'node:assert/strict';
import test from 'node:test';

import { buildShareUrl, isUnusableShareOrigin, mergeShareOrigins } from './shareOrigin.js';

test('filters loopback and personal platform relay hosts', () => {
  assert.equal(isUnusableShareOrigin('http://127.0.0.1:1234'), true);
  assert.equal(isUnusableShareOrigin('http://localhost:1234'), true);
  assert.equal(isUnusableShareOrigin('https://alice.r1.looklook.dev'), true);
  assert.equal(isUnusableShareOrigin('https://team.example.com'), false);
  assert.equal(isUnusableShareOrigin('http://192.168.1.20:1234'), false);
});

test('merges server origins with shared computer fallback without duplicates', () => {
  const list = mergeShareOrigins(
    [
      { origin: 'https://team.example.com', kind: 'custom_https', public: true },
      { origin: 'http://127.0.0.1:1234', kind: 'lan', public: false },
    ],
    {
      sharedUrl: 'http://10.0.0.12:1234/chat/1',
      browserOrigin: 'https://alice.r1.looklook.dev',
      rtcMode: true,
    },
  );
  assert.deepEqual(list, [
    { origin: 'https://team.example.com', kind: 'custom_https', public: true },
    { origin: 'http://10.0.0.12:1234', kind: 'shared_url', public: false },
  ]);
});

test('builds clean share url without double slashes', () => {
  assert.equal(buildShareUrl('https://team.example.com/', '/s/chat/abc'), 'https://team.example.com/s/chat/abc');
  assert.equal(buildShareUrl('', '/s/chat/abc'), '');
});
