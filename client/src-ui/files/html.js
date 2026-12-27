// 与 fsview::SITE_FILE_MAX 一致。源码分段上限不适用于网页。
export const HTML_MAX = 50 * 1024 * 1024;
export const HTML_SANDBOX = 'allow-scripts allow-popups allow-modals allow-forms';

export function htmlSiteUrl(site, name) {
  if (!/^[a-f0-9]{32}$/.test(site?.token) || site?.name !== name || !/^[^/\\]+\.html?$/i.test(name)) {
    throw new Error('Invalid HTML site');
  }
  return '/api/fs/site/' + site.token + '/' + encodeURIComponent(name);
}

// 不能拼接 /fs/read 的分段，按行定位会跳过超长单行的一部分。
export async function fullHtml(doc, download, signal) {
  signal?.throwIfAborted();
  if (!Number.isSafeInteger(doc.size) || doc.size < 0 || doc.size > HTML_MAX) throw new RangeError();
  const unknown = doc.legacy && doc.estimatedSize;
  if (!unknown && doc.offset === 0 && doc.end === doc.size) return doc.text;
  const response = await download(signal);
  const length = response.headers.get('content-length');
  const declared = length != null && !response.headers.has('content-encoding') ? Number(length) : null;
  const expected = unknown ? declared : doc.size;
  if (response.status !== 200 || response.headers.has('content-range') ||
      (declared != null && (!Number.isSafeInteger(declared) || declared < 0 || declared > HTML_MAX || declared !== expected))) {
    await response.body?.cancel();
    throw new Error('HTML size changed');
  }
  // Also bound chunked and decompressed responses. A file can grow after
  // the preview request. Never give a partial script to the browser.
  const decoder = new TextDecoder(doc.encoding || 'utf-8');
  const reader = response.body?.getReader();
  const parts = [];
  let size = 0;
  try {
    while (reader) {
      const { done, value } = await reader.read();
      signal?.throwIfAborted();
      if (done) break;
      size += value.byteLength;
      if (size > (expected ?? HTML_MAX)) throw new Error('HTML size changed');
      parts.push(decoder.decode(value, {stream: true}));
    }
    if ((expected != null && size !== expected) || (unknown && size < doc.end)) throw new Error('Incomplete HTML');
    parts.push(decoder.decode());
    return parts.join('');
  } catch (e) {
    await reader?.cancel().catch(() => {});
    throw e;
  } finally {
    reader?.releaseLock();
  }
}
