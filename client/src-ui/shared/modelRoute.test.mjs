import test from 'node:test';
import assert from 'node:assert/strict';
import { routeHost, routeSummary } from './modelRoute.js';

const t = (key, params = {}) => [key, ...Object.values(params)].join(' ');

test('shows the recipient and outbound proxy without paths or credentials', () => {
  assert.equal(routeHost('https://user:key@api.example.test:8443/v1'), 'api.example.test:8443');
  assert.equal(routeHost('file:///some/path'), '');
  assert.equal(routeSummary(t, {
    kind: 'api', base_url: 'https://api.example.test/v1',
    proxy: { enabled: true, outbound: 'socks5://127.0.0.1:8080' },
  }, 'claude'), 'api.example.test · model.local_proxy · model.route_via 127.0.0.1:8080 · model.route_unchecked');
});

test('shows a network check only for the current route revision', () => {
  const p = {
    kind: 'api', base_url: 'https://api.example.test/v1', route_revision: 'new',
    route_check: { revision: 'old', at: 1700000000000, reached: false },
  };
  assert.match(routeSummary(t, p, 'codex'), /model\.route_unchecked$/);
  p.route_check.revision = 'new';
  assert.match(routeSummary(t, p, 'codex'), /model\.route_unreachable/);
  assert.match(routeSummary(t, { id: 'official', kind: 'official' }, 'claude'), /model\.route_device_config/);
});
