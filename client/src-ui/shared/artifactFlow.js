// A team is selected by its public id. Older lists identify each row by the
// numeric id and may return all the teams in the organization.
export function belongsToTeam(item, team) {
  if (!team) return true;
  return [team.id, team.public_id, team.numeric_id].some((id) => id != null && String(id) === String(item.team_id));
}

export function canPublish(team) {
  return !!team && (team.my_role === 'member' || team.my_role === 'admin');
}

// The personal site uses its own account and accepts only complete submissions.
export const PERSONAL_SPACE = '/_ll/web/space';

// Old servers can have version support without enforcing private defaults.
export function privateWork(capabilities) {
  return capabilities?.private_work === true;
}

export function archiveSupported(base, capabilities) {
  if (!privateWork(capabilities)) return false;
  if (base === PERSONAL_SPACE) return capabilities.console_publish === true;
  return base !== '/api/cloud' || capabilities?.device_artifact_versions === true;
}

function overLimit(size, limit) {
  return Number.isSafeInteger(limit) && limit > 0 && size > limit;
}

const validId = (id) => typeof id === 'string' && /^[A-Za-z0-9_-]{1,128}$/.test(id);
const validDigest = (sha) => typeof sha === 'string' && /^[a-f0-9]{64}$/.test(sha);

function previewLink(value) {
  if (!value || typeof value !== 'string') return '';
  try {
    const url = new URL(value);
    if (!['https:', 'http:'].includes(url.protocol) || url.username || url.password) return '';
    return url.href;
  } catch {
    return '';
  }
}

// Never synthesize a preview URL. A null URL is an explicit answer from a
// current server. An old server can omit it and only return the version number
// used by the database. A receipt is usable only while that id still matches.
export function artifactView(item, receipt) {
  const current = item.current_version_id;
  const listed = Object.hasOwn(item, 'preview_url');
  const matching = !listed && current != null && receipt?.numeric_id != null &&
    String(current) === String(receipt.numeric_id);
  const version = matching ? receipt : item;
  const unavailable = current != null && Object.hasOwn(item, 'current_version_public_id') && !item.current_version_public_id;
  const original = current === null || (!listed && !matching && !item.version_no);
  const preview = item.kind === 'prototype' && current !== null && !unavailable ? previewLink(version.preview_url) : '';
  const sha = item.meta?.blob_sha256;
  return {
    preview,
    staticVersion: !unavailable && item.static_preview === true && item.kind === 'prototype' && current != null &&
      validId(item.current_version_public_id) && Number.isSafeInteger(item.version_no) && item.version_no > 0
      ? item.current_version_public_id : '',
    versionNo: unavailable ? null : version.version_no,
    unavailable,
    original,
    sha: !unavailable && validDigest(sha) ? sha : '',
    filename: typeof item.meta?.filename === 'string' && item.meta.filename ? item.meta.filename : item.title,
  };
}

// Upload bytes or submit text once. The server creates the private entry
// and its first version together. A missing receipt never triggers a retry.
export async function publishArtifact(api, { org, teamId, file, kind, title, content, capabilities }, current) {
  if (!archiveSupported(api.base, capabilities)) return { failed: 'unsupported' };
  if (!org || !teamId || !current()) return { failed: 'context' };
  const step = file ? 'upload' : 'create';
  try {
    if (file && !file.size) return { failed: 'empty' };
    const limit = api.base === '/api/cloud' ? capabilities.device_max_upload_bytes : capabilities.max_upload_bytes;
    if (file && overLimit(file.size, limit)) return { failed: 'size' };
    const body = { team_id: teamId, title, kind, visibility: 'private', content: content || '' };
    if (!file && overLimit(new TextEncoder().encode(JSON.stringify(body)).byteLength, capabilities.version_max_bytes)) {
      return { failed: 'textSize' };
    }
    const result = file
      ? await api.uploadBlob(org, file, { teamId })
      : await api.publishDocument(org, body);
    if (!current()) return { failed: 'context' };
    if (!validId(result?.id) || result.visibility !== 'private') return { failed: step };
    if (file || body.content.trim()) {
      if (!validId(result.version?.id) || result.version.status !== 'published' ||
          result.version_id !== result.version.id || result.version.version_no !== 1) return { failed: 'version' };
    }
    return result;
  } catch (error) {
    return { failed: step, error };
  }
}
