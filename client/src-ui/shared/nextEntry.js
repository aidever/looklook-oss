// The host serving the UI need not be the currently selected API device.
// Probe a small static document on that host. Old gateways return Classic's
// index.html for unknown paths, even with 200, so also check the marker.
export const nextBase = '/static/next/';
export const nextProbe = nextBase + 'realm.html?no_patch=1';
const validDevice = id => typeof id === 'string' && /^[a-zA-Z0-9_-]{1,128}$/.test(id);
const sessionPath = /^\/[st]\/([a-z2-7]{8})$/;

export function nextAddress({ host, behind, selected, owner, multiple }) {
  if (host != null && (!validDevice(host) || host.startsWith('x-'))) return null;
  const query = new URLSearchParams();
  if (host) query.set('d', host);
  // Opening settings must not forward credentials, access links, arbitrary
  // paths or a stale device's session into the new window.
  const session = sessionPath.test(behind) && (!multiple || validDevice(owner));
  const path = session ? behind : '/';
  const device = session && owner ? owner : selected;
  if (device != null && !validDevice(device)) return null;
  if (device || session) query.set('at', path + (device ? '?d=' + device : ''));
  return query.size ? nextBase + '?' + query : nextBase;
}

export async function hasNext(signal, request = fetch) {
  const response = await request(nextProbe, {
    cache: 'no-store', credentials: 'same-origin', redirect: 'error', signal,
  });
  if (response.status === 404) return false;
  if (!response.ok) throw new Error('Next probe failed');
  const html = await response.text();
  return !signal.aborted && html.includes('<meta name="looklook-next-realm">');
}
