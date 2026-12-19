// Keep mutations scoped to the device and the archive generation the user saw.
export async function changeSession(client, item, operation) {
  const path = '/instances/' + item.id;
  const guard = '?archived_at=' + (item.archived_at ?? 0);
  if (operation === 'delete') {
    await client.del(path + guard);
    try {
      localStorage.removeItem('looklook.chat-draft.' + item.id);
    } catch {
      // The server deletion already succeeded even if browser storage is blocked.
    }
    return;
  }
  if (operation === 'restore') return client.post(path + '/restore' + guard);
  if (operation !== 'archive') throw new Error('Unknown session operation');
  const result = await client.post(path + '/archive', { stop_running: Boolean(item.running || item.task_alive) });
  if (!result?.archived_at) throw new Error('Missing archive timestamp');
  return result;
}

// A partial failure must never retry successful deletes or undo another archive.
export async function changeSessions(items, operation, clientFor) {
  const done = [], failed = [];
  for (const item of items) {
    try {
      const result = await changeSession(clientFor(item), item, operation);
      done.push(operation === 'archive' ? { ...item, archived_at: result.archived_at } : item);
    } catch (error) {
      failed.push({ item, error });
    }
  }
  return { done, failed };
}
