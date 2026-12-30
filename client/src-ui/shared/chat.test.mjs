import assert from 'node:assert/strict';
import { test } from 'node:test';

import { quotaInterrupted, sendCodexNew, skillRefs, removeSkill, assistTrigger, commandMatches, commandChoices, asyncQuestionCard, asyncQuestionText, continueState, applyEvent, previewVisible, editArrived, contextGauge, contextSegments, ctxToolCat, estTokens, fitSegments, segmentCats, directoryMentions, mentionPath, insertMention, consumeSkillQuery, mentionAt, skillAt, slashAt, backgroundCounts, chatRows, conversationResources, diffLines, diffStat, EMPTY, fieldKind, knownDialog, latestTodos, limitResetAt, localFilePath, localFileRef, pendingLocalPath, lineDiff, baseModel, modelFamily, modelLabel, modelView, parseJson, popoverLayout, questionAnswers, questionReply, slashAction, splitLinks, tokens, resultsById, toolCounts, toolSummary, toolUseIds, workParts } from './chat.js';

test('events merge into the tail and update the last item', () => {
  let s = applyEvent(EMPTY, 'snapshot', { status: { phase: 'idle' }, start: 10, total: 12, items: [{ key: 'a' }, { key: 'b' }] });
  s = applyEvent(s, 'items', { start: 11, items: [{ key: 'b', more: 1 }, { key: 'c' }] });
  assert.deepEqual(s.items.map((i) => i.key), ['a', 'b', 'c']);
  assert.equal(s.items[1].more, 1);
  assert.equal(s.total, 13);
  s = applyEvent(s, 'older', { start: 8, items: [{ key: 'y' }, { key: 'z' }] });
  assert.equal(s.start, 8);
  assert.deepEqual(s.items.map((i) => i.key), ['y', 'z', 'a', 'b', 'c']);
  s = applyEvent(s, 'status', { phase: 'running' });
  assert.equal(s.status.phase, 'running');
});

test('applyEvent ignores null or invalid payloads without throwing', () => {
  const base = applyEvent(EMPTY, 'snapshot', { status: { phase: 'idle' }, start: 0, total: 1, items: [{ key: 'a' }] });
  assert.equal(applyEvent(base, 'snapshot', null), base);
  assert.equal(applyEvent(base, 'items', null), base);
  assert.equal(applyEvent(base, 'older', undefined), base);
  assert.equal(applyEvent(base, 'status', null), base);
});

test('loading flag stays true across status updates until snapshot or detached', () => {
  let s = applyEvent(EMPTY, 'snapshot', { status: { phase: 'idle', loading: true }, start: 0, total: 0, items: [] });
  assert.equal(s.status.loading, true);
  // 单独的 status 事件先到了（reset 触发的新快照还没回来）：保持 loading，不闪空页
  s = applyEvent(s, 'status', { phase: 'idle', loading: false, model: 'gemini' });
  assert.equal(s.status.loading, true);
  assert.equal(s.status.model, 'gemini');
  // 掉线/加载失败（detached）：立刻清掉 loading 显示错误
  const detached = applyEvent(s, 'status', { phase: 'detached', loading: false, reason: 'agy_unavailable' });
  assert.equal(detached.status.loading, false);
  // 真正的新快照回来（哪怕真的是 0 条）：按快照清掉 loading
  const emptySnap = applyEvent(s, 'snapshot', { status: { phase: 'idle', loading: false }, start: 0, total: 0, items: [] });
  assert.equal(emptySnap.status.loading, false);
  // 已有条目时 status 正常覆盖
  const withItems = applyEvent(s, 'items', { start: 0, items: [{ key: 'g:0:0' }] });
  const afterStatus = applyEvent(withItems, 'status', { phase: 'idle', loading: false });
  assert.equal(afterStatus.status.loading, false);
});

test('tool results pair with tool uses', () => {
  const items = [
    { k: 'assistant', blocks: [{ t: 'tool_use', id: 't1', name: 'Bash', input: { command: 'ls' } }] },
    { k: 'tool_result', tool_use_id: 't1', content: 'a' },
  ];
  assert.equal(resultsById(items).get('t1').content, 'a');
  assert.ok(toolUseIds(items).has('t1'));
});

test('summaries', () => {
  assert.equal(toolSummary('Bash', { command: 'ls  -la\n' }), 'ls -la');
  assert.equal(toolSummary('Bash', { command: 'ls -la', description: 'List files' }), 'List files');
  assert.equal(toolSummary('Edit', { file_path: '/home/a/proj/src/main.rs' }), 'src/main.rs');
  assert.equal(toolSummary('mcp__demo__run', { name: 'web' }), 'web');
  assert.equal(toolSummary('TodoWrite', { todos: [{ status: 'completed' }, { status: 'pending' }] }), '1/2');
});

test('diffs', () => {
  const d = lineDiff('a\nb\nc', 'a\nB\nc');
  assert.deepEqual(d.map((l) => l.t + l.text), [' a', '-b', '+B', ' c']);
  assert.deepEqual(diffStat(d), { add: 1, del: 1 });
  const p = diffLines('Edit', {}, { structuredPatch: [{ oldStart: 1, oldLines: 1, newStart: 1, newLines: 1, lines: ['-a', '+b', ' c'] }] });
  assert.deepEqual(p.map((l) => l.t), ['@', '-', '+', ' ']);
  assert.equal(diffLines('Write', { content: 'x\ny' }).length, 2);
  assert.equal(diffLines('Write', { content: 'x\ny\n' }).length, 2);
  assert.deepEqual(diffLines('Write', { content: 'x\ny' }).map((l) => l.no), [1, 2]);
  const patch = [{ oldStart: 3, oldLines: 2, newStart: 3, newLines: 2, lines: [' a', '-b', '+c'] }];
  assert.deepEqual(diffLines('Edit', {}, { structuredPatch: patch }).map((l) => `${l.t}${l.no ?? ''}`), ['@', ' 3', '-4', '+4']);
});

test('todos, slash commands, answers', () => {
  const todoItem = { k: 'assistant', blocks: [{ t: 'tool_use', name: 'TodoWrite', input: { todos: [{ content: '1', status: 'in_progress' }] } }] };
  assert.equal(latestTodos([todoItem]).length, 1);
  assert.equal(latestTodos([]), null);
  assert.equal(latestTodos([todoItem, { k: 'turn', ms: 1200 }]), null, '这一轮结束后不再挂旧待办');
  assert.equal(latestTodos([todoItem, { k: 'interrupt' }]), null, '被打断后不再挂旧待办');
  assert.equal(latestTodos([todoItem, { k: 'user', text: 'next turn' }]), null, '新一轮用户消息后不再挂上一轮待办');
  assert.equal(latestTodos([todoItem, { k: 'user', text: 'follow up', mid: true }]).length, 1, '同轮插话继续保留当前待办');
  assert.equal(slashAction('/model'), 'model');
  assert.equal(slashAction(' /resume '), 'history');
  assert.equal(slashAction('/model sonnet'), null, '带参数的照常送进去');
  assert.equal(slashAction('/compact'), null);
  assert.equal(slashAction('model'), null);
  assert.equal(slashAction('/worktree', 'codex'), 'worktree');
  assert.equal(slashAction('/worktree', 'claude'), null, '只有 Codex 有');
  const qs = [{ question: '颜色？' }, { question: '水果？' }, { question: '空的' }];
  assert.deepEqual(questionAnswers(qs, { 0: { labels: ['红'] }, 1: { labels: ['苹果'], other: '梨' } }), { '颜色？': '红', '水果？': '苹果, 梨' });
  assert.deepEqual(questionAnswers(qs, { 1: { labels: ['A, B', 'C'] } }, { arrays: true }), { '水果？': ['A, B', 'C'] });
  // 单选：自己填了又点回选项，填的不算；点进自己填（labels 清空）只发填的
  assert.deepEqual(questionAnswers(qs, { 0: { labels: ['红'], other: '紫', otherOn: false } }), { '颜色？': '红' });
  assert.deepEqual(questionAnswers(qs, { 0: { labels: [], other: '紫', otherOn: true } }), { '颜色？': '紫' });
});

test('Claude keeps original question and labels separate from typed text, including commas', () => {
  const questions = [{ question: '选什么？', answerKey: 'alias' }, { question: '颜色？' }, { question: '__proto__' }];
  const picked = {
    0: { labels: ['甲, 乙', '双语 B'], other: ' 甲, 另加一项 ' },
    1: { labels: ['蓝色'], other: '旧草稿', otherOn: false },
    2: { other: '蓝色', otherOn: true },
  };
  assert.deepEqual(questionReply(questions, picked), {
    answers: { '选什么？': '甲, 乙, 双语 B, 甲, 另加一项', '颜色？': '蓝色', ['__proto__']: '蓝色' },
    answer_labels: { '选什么？': ['甲, 乙', '双语 B'], '颜色？': ['蓝色'], ['__proto__']: [] },
  });
  assert.deepEqual(questionReply(questions, picked, { arrays: true }), {
    answers: { alias: ['甲, 乙', '双语 B', '甲, 另加一项'], '颜色？': ['蓝色'], ['__proto__']: ['蓝色'] },
  });
  assert.deepEqual(questionReply(questions, { 0: { other: '  ' } }), { answers: {}, answer_labels: {} });
});

test('consecutive tool calls are grouped', () => {
  const use = (id, name) => ({ t: 'tool_use', id, name, input: {} });
  const res = (id) => ({ k: 'tool_result', key: `r${id}`, tool_use_id: id });
  const items = [
    { k: 'user', key: 'u', text: 'hi' },
    { k: 'assistant', key: 'a1', blocks: [{ t: 'text', text: '先看看' }, use('1', 'Read')] },
    res('1'),
    { k: 'assistant', key: 'a2', blocks: [{ t: 'thinking', text: ' ' }, use('2', 'Grep'), use('3', 'Read')] },
    res('2'),
    res('3'),
    { k: 'assistant', key: 'a3', blocks: [use('4', 'Edit')] },
    res('4'),
    { k: 'assistant', key: 'a4', blocks: [use('5', 'TodoWrite'), use('6', 'Bash'), { t: 'text', text: '好了' }] },
    { k: 'tool_result', key: 'orphan', tool_use_id: 'gone' },
  ];
  const rows = chatRows(items);
  assert.deepEqual(rows.map((r) => r.k), ['item', 'text', 'group', 'tool', 'tool', 'text', 'item']);
  assert.deepEqual(rows[2].calls.map((c) => c.id), ['1', '2', '3', '4']);
  assert.equal(rows[2].key, 'g:1');
  assert.deepEqual(toolCounts(rows[2].calls), [['Read', 2], ['Grep', 1], ['Edit', 1]]);
  // 待办不合并，打断了分组；后面单独一个调用不成组
  assert.equal(rows[3].block.name, 'TodoWrite');
  assert.equal(rows[4].block.name, 'Bash');
});

test('model labels', () => {
  assert.equal(modelLabel('claude-opus-5-5'), 'Opus 5.5');
  assert.equal(modelLabel('claude-haiku-4-5-20251001'), 'Haiku 4.5');
  assert.equal(modelLabel('claude-sonnet-5-5[1m]'), 'Sonnet 5.5 1M');
  assert.equal(modelLabel('claude-fable-5'), 'Fable 5');
  assert.equal(modelLabel('sonnet'), 'Sonnet');
  assert.equal(modelLabel('opusplan'), 'opusplan');
  assert.equal(modelFamily('claude-opus-5-5'), 'opus');
  assert.equal(modelFamily('default'), '');
  assert.equal(baseModel('claude-haiku-4-5-20251001[1m]'), 'claude-haiku-4-5');
  assert.equal(tokens(950), '950');
  assert.equal(tokens(12345), '12k');
  assert.equal(tokens(1234), '1.2k');
  assert.equal(tokens(1_500_000), '1.5M');
});

test('model button follows the real model', () => {
  const options = [
    { value: 'default', label: 'Default', description: 'Opus 5.5', model: 'claude-opus-5-5' },
    { value: 'claude-opus-5-5', label: 'Opus 5.5', model: 'claude-opus-5-5' },
    { value: 'claude-sonnet-5-5', label: 'Sonnet 5.5', model: 'claude-sonnet-5-5' },
    { value: 'sonnet', label: 'GLM 4.6', model: 'glm-4.6' },
  ];
  // 终端里切过模型：按最近一条回复显示
  assert.deepEqual(modelView({ model: 'claude-opus-5-5', actual_model: 'claude-sonnet-5-5' }, options), { checked: 'claude-sonnet-5-5', label: 'Sonnet 5.5', pending: false, mismatch: null });
  // 刚在界面上选了，还没有回复
  assert.deepEqual(modelView({ model: 'claude-sonnet-5-5', actual_model: 'claude-opus-5-5', model_pending: true, model_chosen: true }, options), { checked: 'claude-sonnet-5-5', label: 'Sonnet 5.5', pending: true, mismatch: null });
  // 默认
  assert.equal(modelView({ model: 'default', actual_model: 'claude-opus-5-5' }, options).checked, 'default');
  assert.equal(modelView({ model: 'default', actual_model: 'claude-opus-5-5' }, options).label, 'Opus 5.5');
  // 别名指到服务商的模型，回复也是它
  assert.deepEqual(modelView({ model: 'sonnet', actual_model: 'glm-4.6', model_chosen: true }, options), { checked: 'sonnet', label: 'GLM 4.6', pending: false, mismatch: null });
  // 选的和实际的对不上
  assert.equal(modelView({ model: 'claude-sonnet-5-5', actual_model: 'claude-haiku-5-5', model_chosen: true }, options).mismatch, 'Haiku 5.5');
  // 没有目录时的别名
  assert.equal(modelView({ model: 'opus', actual_model: 'claude-opus-5-5', model_chosen: true }, [{ value: 'opus', label: 'Opus', model: '' }]).mismatch, null);
  assert.equal(modelView(null, []).label, '');
});

test('background counts', () => {
  assert.deepEqual(backgroundCounts({ background: [{ n: 2, kind: 'shell' }], agents: 0 }), { shell: 2 });
  assert.deepEqual(backgroundCounts({ background: [{ n: 1, kind: 'subagent' }], agents: 3 }), { subagent: 3 });
  assert.deepEqual(backgroundCounts(null), {});
});

test('conversationResources: 链接、搜索、图片，最近的在前、去重、标出最近一轮', () => {
  const items = [
    { k: 'user', text: 'a' },
    { k: 'assistant', blocks: [{ t: 'text', text: '见 https://old.example/x。' }] },
    { k: 'user', text: 'b' },
    { k: 'assistant', blocks: [{ t: 'tool_use', id: 's', name: 'WebSearch', input: { query: 'rust tokio' } }] },
    { k: 'tool_result', tool_use_id: 's', content: 'Tokio docs https://tokio.rs/\nOld https://old.example/x' },
    { k: 'assistant', blocks: [{ t: 'tool_use', id: 'r', name: 'Read', input: { file_path: 'C:\pics\a.png' } }, { t: 'text', text: '参考 https://tokio.rs/' }] },
  ];
  const r = conversationResources(items);
  assert.deepEqual(
    r.map((x) => [x.kind, x.value, x.turn]),
    [
      ['link', 'https://tokio.rs/', true],
      ['image', 'C:\pics\a.png', true],
      ['link', 'https://old.example/x', true],
      ['search', 'rust tokio', true],
    ],
  );
  assert.equal(r[0].title, '');
  const cjk = conversationResources([
    { k: 'assistant', blocks: [{ t: 'text', text: '进度（https://github.com/aidever/looklook-oss/actions/runs/46850109522）见上' }] },
  ]);
  assert.deepEqual(
    cjk.map((x) => x.value),
    ['https://github.com/aidever/looklook-oss/actions/runs/46850109522'],
  );
});

test('工具参数与结果：认出 JSON、网址，长文字单独成块', () => {
  assert.deepEqual(parseJson(' {"url": "https://a.b/c", "ok": true} '), { url: 'https://a.b/c', ok: true });
  assert.deepEqual(parseJson('[1, 2]'), [1, 2]);
  assert.equal(parseJson('Published: {"a": 1}'), null);
  assert.equal(parseJson('{bad json}'), null);
  assert.equal(parseJson('42'), null);
  assert.deepEqual(splitLinks('已发布到 https://claude.ai/artifact/abc。完成'), [{ text: '已发布到 ' }, { text: 'https://claude.ai/artifact/abc', url: 'https://claude.ai/artifact/abc' }, { text: '。完成' }]);
  assert.deepEqual(splitLinks('see https://x.y/z.'), [{ text: 'see ' }, { text: 'https://x.y/z', url: 'https://x.y/z' }, { text: '.' }]);
  assert.deepEqual(splitLinks('no links'), [{ text: 'no links' }]);
  assert.equal(fieldKind({ a: 1 }), 'json');
  assert.equal(fieldKind('{"a": 1}'), 'json');
  assert.equal(fieldKind('https://claude.ai/x'), 'link');
  assert.equal(fieldKind('line 1\nline 2'), 'block');
  assert.equal(fieldKind('x'.repeat(200)), 'block');
  assert.equal(fieldKind('publish'), 'inline');
  assert.equal(fieldKind(3), 'inline');
});

test('认不出的工具：标题挑说明性的参数', () => {
  assert.equal(toolSummary('Artifact', { icon: 'chart', file_path: '/tmp/a/report.html' }), 'a/report.html');
  assert.equal(toolSummary('mcp__docs__create', { kind: 'doc', title: '周报' }), '周报');
  assert.equal(toolSummary('mcp__x__y', { foo: 'bar' }), 'bar');
});

test('参数被截断的工具调用记下所在的条目', () => {
  const items = [{ key: 'k1', k: 'assistant', blocks: [{ t: 'tool_use', id: 't1', name: 'Artifact', input: {}, truncated: true }] }];
  const rows = chatRows(items);
  assert.equal(rows[0].block.item, 'k1');
});

test('运行中的状态行：中文界面换成中文动词，去掉时间；表里没有的原样显示', async () => {
  const { spinnerText, claudeSpinnerText, pickSpinnerVerb, SPINNER_ZH } = await import('./spinner.js');
  assert.deepEqual(spinnerText('Unraveling… (8s · ↓ 22 tokens · thinking)', 'zh-CN'), { text: '抽丝剥茧…', detail: '↓ 22 tokens · 思考中', orig: 'Unraveling' });
  assert.deepEqual(spinnerText('Unraveling… (1m 3s)', 'en-US'), { text: 'Unraveling…', detail: '', orig: '' });
  assert.deepEqual(spinnerText('Manifesting… (thought for 1s)', 'zh-CN'), { text: '心想事成…', detail: '想了 1s', orig: 'Manifesting' });
  assert.deepEqual(spinnerText('Running tests…', 'zh-CN'), { text: 'Running tests…', detail: '', orig: '' });
  assert.equal(spinnerText("Beboppin'…", 'zh-CN').text, '踏歌而行…');
  assert.deepEqual(spinnerText('thinking', 'zh-CN'), { text: '正在思考…', detail: '', orig: '' });
  assert.deepEqual(spinnerText('thinking', 'en-US'), { text: 'Thinking…', detail: '', orig: '' });
  assert.deepEqual(spinnerText('compacting', 'zh-CN'), { text: '正在压缩上下文…', detail: '', orig: '' });
  assert.deepEqual(spinnerText('compacting', 'en-US'), { text: 'Compacting the conversation…', detail: '', orig: '' });
  assert.deepEqual(spinnerText('retrying', 'zh-CN'), { text: '正在重试…', detail: '', orig: '' });
  assert.deepEqual(spinnerText('retrying', 'en-US'), { text: 'Retrying…', detail: '', orig: '' });
  assert.deepEqual(claudeSpinnerText('thinking', '', 'zh-CN', 'Simmering'), { text: '文火慢炖…', detail: '思考中', orig: 'Simmering' });
  assert.deepEqual(claudeSpinnerText('thinking', '', 'en-US', 'Simmering'), { text: 'Simmering…', detail: 'thinking', orig: '' });
  assert.deepEqual(claudeSpinnerText('thinking', '', 'zh-CN', 'Simmering', 'Running tests'), { text: 'Running tests…', detail: '思考中', orig: '' });
  assert.deepEqual(claudeSpinnerText('', '', 'zh-CN', 'Clauding', '检查构建脚本…'), { text: '检查构建脚本…', detail: '', orig: '' });
  assert.deepEqual(claudeSpinnerText('', '', 'zh-CN', 'Clauding'), { text: '云中漫步…', detail: '', orig: 'Clauding' });
  assert.deepEqual(claudeSpinnerText('', 'Bash', 'zh-CN', 'Clauding', 'Running tests'), { text: '', detail: '', orig: '' });
  assert.deepEqual(claudeSpinnerText('compacting', '', 'zh-CN', 'Clauding', 'Running tests'), { text: '正在压缩上下文…', detail: '', orig: '' });
  assert.deepEqual(claudeSpinnerText('retrying', '', 'zh-CN', 'Clauding', 'Running tests'), { text: '正在重试…', detail: '', orig: '' });
  assert.ok(Object.hasOwn(SPINNER_ZH, pickSpinnerVerb(() => 0.5)));
  assert.ok(Object.keys(SPINNER_ZH).length >= 187);
});

test('时间点解析：微秒、没写时区、秒数', async () => {
  const { parseInstant } = await import('./time.js');
  assert.equal(parseInstant('2026-10-24T17:59:59.943648+00:00'), Date.UTC(2026, 9, 24, 17, 59, 59, 943));
  assert.equal(parseInstant('2026-10-24T17:59:59'), Date.UTC(2026, 9, 24, 17, 59, 59));
  assert.equal(parseInstant('2026-10-24T18:00:00+08:00'), Date.UTC(2026, 9, 24, 10));
  assert.equal(parseInstant(1792583484), 1792583484000);
  assert.ok(Number.isNaN(parseInstant('junk')));
});

test('trust and bypass dialogs are recognized by their options', () => {
  // 60 列时目录折成两行（2.1.310 实测）
  const trust = { title: 'Accessing workspace:', body: ['/tmp/claude-0/-workspace-', '29ccd47f9839/proj', '', 'Quick safety check: …'], options: [{ label: 'No, exit' }, { label: 'Yes, I trust this folder' }] };
  assert.deepEqual(knownDialog(trust), { kind: 'trust', path: '/tmp/claude-0/-workspace-29ccd47f9839/proj' });
  const bypass = { title: 'WARNING: Claude Code running in Bypass Permissions mode', body: ['In Bypass Permissions mode, …'], options: [{ label: 'No, exit' }, { label: 'Yes, I accept' }] };
  assert.deepEqual(knownDialog(bypass), { kind: 'bypass', path: '' });
  assert.equal(knownDialog({ title: 'Bash command', body: [], options: [{ label: 'Yes' }, { label: 'No' }] }), null);
  assert.equal(knownDialog(null), null);
});

test('links to files on this computer', () => {
  assert.equal(localFilePath('/Users/a/.codex/sessions/2026/10/23/rollout-x.jsonl'), '/Users/a/.codex/sessions/2026/10/23/rollout-x.jsonl');
  assert.equal(localFilePath('/Users/a/my%20proj/src/main.rs:12'), '/Users/a/my proj/src/main.rs');
  assert.equal(localFilePath('/p/a.rs:12:3'), '/p/a.rs');
  assert.equal(localFilePath('/p/a.rs#L12-L20'), '/p/a.rs');
  assert.equal(localFilePath('/p/shot.png?v=2'), '/p/shot.png');
  assert.equal(localFilePath('file:///C:/out/a.pdf'), 'C:/out/a.pdf');
  assert.equal(localFilePath('F:\\out\\a.pdf'), 'F:\\out\\a.pdf');
  assert.equal(localFilePath('file:///home/a/x.txt'), '/home/a/x.txt');
  assert.equal(localFilePath('sandbox:/tmp/login.png'), '/tmp/login.png');
  assert.equal(localFilePath('sandbox:///tmp/login.png'), '/tmp/login.png');
  // 相对路径在给出 cwd 时按会话目录解析并规范化 `.` / `..`
  assert.equal(localFilePath('screenshots/login.png', '/work/app'), '/work/app/screenshots/login.png');
  assert.equal(localFilePath('./patches/frontend.patch', '/work/app'), '/work/app/patches/frontend.patch');
  assert.equal(localFilePath('../shared/backend.patch', '/work/app'), '/work/shared/backend.patch');
  assert.equal(localFilePath('patches/fe.patch', 'C:\\work\\app'), 'C:\\work\\app\\patches\\fe.patch');
  assert.deepEqual(localFileRef('src/app.js#L12-L20', '/work/app'), { path: '/work/app/src/app.js', from: 12, to: 20 });
  assert.deepEqual(localFileRef('/p/a.rs:12:3'), { path: '/p/a.rs', from: 12, to: 12 });
  // ~/ 路径无法同步展开，由 pendingLocalPath 交给后端 /fs/exists 展开
  assert.equal(localFilePath('~/patches/frontend.patch', '/work/app'), null);
  assert.deepEqual(pendingLocalPath('~/patches/frontend.patch'), { path: '~/patches/frontend.patch', from: 0, to: 0 });
  assert.deepEqual(pendingLocalPath('screenshots/mobile.png?t=1'), { path: 'screenshots/mobile.png', from: 0, to: 0 });
  assert.deepEqual(pendingLocalPath('src/app.js:42'), { path: 'src/app.js', from: 42, to: 42 });
  for (const h of ['https://x.com/a', '//cdn/x.js', 'docs/a.md', '#top', 'mailto:a@b.c', 'javascript:alert(1)', 'data:image/png;base64,a', '', null]) {
    assert.equal(localFilePath(h), null, String(h));
  }
  for (const h of ['https://x.com/a', '//cdn/x.js', '#top', 'mailto:a@b.c', 'javascript:alert(1)', 'data:image/png;base64,a', '/abs/a.png', 'C:\\a.png', '', null]) {
    assert.equal(pendingLocalPath(h), null, String(h));
  }
});

test('emails are masked', async () => {
  const { maskEmail } = await import('./chat.js');
  assert.equal(maskEmail('john@example.com'), 'jo***@ex***.com');
  assert.equal(maskEmail('a@b.co'), 'a***@b***.co');
  assert.equal(maskEmail('ab@host'), 'a***@ho***');
  const { maskEmails } = await import('./chat.js');
  assert.equal(maskEmails("john@example.com's Organization"), "jo***@ex***.com's Organization");
  assert.equal(maskEmails('Acme Inc'), 'Acme Inc');
});

test('sub-agents from the conversation', async () => {
  const { conversationAgents } = await import('./chat.js');
  const items = [
    { k: 'assistant', ts: 't0', blocks: [{ t: 'tool_use', id: 'a1', name: 'Agent', input: { description: 'helper', agent_thread_id: 'th1' } }] },
    { k: 'tool_result', tool_use_id: 'a1', content: 'ok', extra: { agentId: 'th1' } },
    { k: 'assistant', blocks: [{ t: 'tool_use', id: 'a1#9', name: 'Agent', input: { description: 'helper', agent_thread_id: 'th1' } }] },
    { k: 'assistant', blocks: [{ t: 'tool_use', id: 't2', name: 'Task', input: { description: 'search', subagent_type: 'Explore', prompt: 'find x' } }] },
  ];
  const a = conversationAgents(items, true);
  assert.equal(a.length, 2);
  assert.deepEqual([a[0].id, a[0].tool_use_id, a[0].runs, a[0].state, a[0].started], ['th1', 'a1', 2, 'running', 't0']);
  assert.deepEqual([a[1].type, a[1].prompt, a[1].state], ['Explore', 'find x', 'running']);
  assert.equal(conversationAgents(items, false)[1].state, 'ended');
});

test('work parts: process collapses into one block, trailing text is the answer', () => {
  const text = (key) => ({ k: 'text', key, block: { t: 'text', text: key } });
  const tool = (key) => ({ k: 'tool', key, block: { t: 'tool_use', id: key } });
  const item = (key, k, extra) => ({ k: 'item', key, item: { k, key, ...extra } });
  const rows = [item('u1', 'user'), text('a'), tool('b'), text('c'), text('d'), item('t1', 'turn', { ms: 9000 }), item('u2', 'user'), text('e'), item('u3', 'user'), tool('f')];
  const parts = workParts(rows, false);
  assert.deepEqual(parts.map((p) => (p.k === 'work' ? `W${p.rows.join('')}${p.answer ? '+' : ''}` : p.n)), [0, 'W12+', 3, 4, 5, 6, 7, 8, 'W9']);
  assert.equal(parts[1].turn.ms, 9000);
  assert.equal(parts[1].running, false);
  // 还在跑：最后一段连文字一起都在处理过程里
  const live = workParts([item('u1', 'user'), tool('a'), text('b')], true);
  assert.deepEqual(live[1], { k: 'work', key: 'w:a', rows: [1, 2], running: true, answer: false, turn: null });
  // 没配上的工具结果不打断处理过程
  assert.deepEqual(workParts([tool('a'), item('r', 'tool_result'), text('b')], false).map((p) => p.k), ['work', 'row']);
});

test('skillAt / consumeSkillQuery / slashAt：$技能、开头的 /命令', () => {
  assert.deepEqual(skillAt('用 $pd', 5), { start: 2, q: 'pd' });
  assert.deepEqual(skillAt('$', 1), { start: 0, q: '' });
  assert.equal(skillAt('a$b', 3), null, '前面不是空白不算');
  assert.equal(skillAt('$a b', 4), null);
  assert.deepEqual(consumeSkillQuery('用 $pd 读', 2, 5), { text: '用  读', caret: 2 });
  assert.equal(slashAt('/re', 3), '/re');
  assert.equal(slashAt('/ 说点什么', 1), '/', '后面已经有字也能补全');
  assert.equal(slashAt('/review 改', 9), null, '光标不在第一个词里');
  assert.equal(slashAt('/rev', 2), null, '光标后面紧跟着字');
  assert.equal(slashAt('hi /x', 5), null);
});

test('@~/ 逐层补全，支持带空格的目录、中文文件名和光标后的正文', () => {
  const dir = insertMention('看 @~/D后文', 2, 6, '~/My Docs/');
  assert.equal(dir.text, '看 @"~/My Docs/"后文');
  const active = mentionAt(dir.text, dir.caret);
  assert.deepEqual(active, { start: 2, q: '~/My Docs/' });
  const file = insertMention(dir.text, active.start, dir.caret, '~/My Docs/报告.md');
  assert.equal(file.text, '看 @"~/My Docs/报告.md" 后文');
  assert.equal(mentionAt(file.text, file.caret), null);
  assert.equal(file.text.slice(file.caret), '后文');
});

test('@ 路径只匹配当前层，忽略大小写、优先前缀，不用回退目录拼路径', () => {
  assert.deepEqual(mentionPath('~'), mentionPath('~/'));
  assert.deepEqual(mentionPath('~\\.Co'), { dir: '~/', term: '.co' });
  assert.deepEqual(mentionPath('C:\\Users\\Ab'), { dir: 'C:/Users/', term: 'ab' });
  assert.deepEqual(mentionPath('/tmp/'), { dir: '/tmp/', term: '' });
  for (const q of ['', 'src/chat', '~user']) assert.equal(mentionPath(q), null);
  const entries = [{ name: 'MyDocs', is_dir: true }, { name: 'Doc.txt', is_dir: false }, { name: 'other', is_dir: false }];
  const path = mentionPath('~/DoC');
  assert.deepEqual(directoryMentions({ entries }, path).map(m => m.path), ['~/Doc.txt', '~/MyDocs/']);
  assert.deepEqual(directoryMentions({ entries, exists: false }, path), []);
  assert.deepEqual(directoryMentions({ entries, denied: true }, path), []);
});

test('mentionAt / insertMention：输入框里的 @ 提示', () => {
  assert.deepEqual(mentionAt('看看 @src/ch', 10), { start: 3, q: 'src/ch' });
  assert.deepEqual(mentionAt('@', 1), { start: 0, q: '' });
  assert.equal(mentionAt('a@b.com', 7), null, '邮箱不算');
  assert.equal(mentionAt('@a b', 4), null, '打了空格就结束');
  assert.deepEqual(insertMention('看 @ch 吧', 2, 5, 'src/chat.js'), { text: '看 @src/chat.js  吧', caret: 15 });
  assert.deepEqual(insertMention('@s', 0, 2, 'src/'), { text: '@src/', caret: 5 }, '目录不加空格，接着找');
  assert.equal(insertMention('@m', 0, 2, 'my file.txt').text, '@"my file.txt" ');
});

test('quotes and attachments round-trip through the message text', async () => {
  const { composeMessage, parseUserText, attachName } = await import('./chat.js');
  const msg = composeMessage('整体不错', [{ quote: '第一行\n\n第二行', note: '这里改成 X' }, { quote: 'B', note: '' }], ['/tmp/att/20261106-101530-a.pdf']);
  assert.equal(msg, '> 第一行\n>\n> 第二行\n这里改成 X\n\n> B\n\n整体不错\n\n[Attached file: /tmp/att/20261106-101530-a.pdf]');
  const p = parseUserText(msg);
  assert.deepEqual(p.files, ['/tmp/att/20261106-101530-a.pdf']);
  assert.deepEqual(p.parts, [
    { k: 'quote', text: '第一行\n\n第二行' },
    { k: 'text', text: '这里改成 X' },
    { k: 'quote', text: 'B' },
    { k: 'text', text: '整体不错' },
  ]);
  assert.equal(attachName('/tmp/att/20261106-101530-a.pdf'), 'a.pdf');
  assert.deepEqual(parseUserText('plain\n'), { parts: [{ k: 'text', text: 'plain' }], files: [] });
  assert.equal(composeMessage('', [], ['/a']), '[Attached file: /a]');
});

test('助理记忆的工具单独一行，不进工具组，也不收进处理过程', () => {
  const tu = (id, name, input = {}) => ({ t: 'tool_use', id, name, input });
  const M = 'mcp__looklook_assistant__memory';
  const items = [
    { k: 'user', key: 'u1', text: '以后汇报别超过三句' },
    { k: 'assistant', key: 'a1', blocks: [tu('t1', 'Read'), tu('t2', M, { command: 'str_replace', path: '/memories/you/说话.md' }), tu('t3', 'Bash'), { t: 'text', text: '记住了' }] },
    { k: 'turn', key: 'e1' },
  ];
  const rows = chatRows(items, new Set());
  assert.deepEqual(rows.map((r) => r.k), ['item', 'tool', 'memory', 'tool', 'text', 'item']);
  const parts = workParts(rows, false);
  const work = parts.filter((p) => p.k === 'work');
  assert.equal(work.length, 1);
  assert.ok(!work[0].rows.some((n) => rows[n].k === 'memory'));
  assert.ok(parts.some((p) => p.k === 'row' && rows[p.n].k === 'memory'));
  // 只有记忆、没有别的处理过程：不画空的处理过程
  const only = chatRows([{ k: 'user', key: 'u', text: 'x' }, { k: 'assistant', key: 'a', blocks: [tu('m', 'mcp__looklook_assistant__memory_forget'), { t: 'text', text: '好' }] }], new Set());
  assert.ok(!workParts(only, false).some((p) => p.k === 'work'));
  // 只是看记忆：普通工具
  const look = chatRows([{ k: 'assistant', key: 'a', blocks: [tu('v', M, { command: 'view', path: '/memories' })] }], new Set());
  assert.deepEqual(look.map((r) => r.k), ['tool']);
});

test('contextGauge: 设了自动压缩点按压缩点算，否则按窗口', () => {
  const g = contextGauge(150_000, 1_000_000, { enabled: true, at: 300_000 });
  assert.equal(g.total, 300_000);
  assert.equal(g.at, 300_000);
  assert.equal(g.window, 1_000_000);
  assert.equal(g.pct, 50);
  assert.equal(contextGauge(150_000, 1_000_000, { enabled: false, at: 300_000 }).total, 1_000_000);
  assert.equal(contextGauge(150_000, 1_000_000, null).pct, 15);
  // 压缩点比窗口大：按窗口封顶
  assert.equal(contextGauge(100_000, 200_000, { enabled: true, at: 400_000 }).total, 200_000);
  // 窗口还不知道但设了压缩点：照样按压缩点算
  assert.equal(contextGauge(100_000, 0, { enabled: true, at: 400_000 }).pct, 25);
  assert.equal(contextGauge(100_000, 0, null).total, 0);
  assert.equal(contextGauge(950_000, 1_000_000, null).level, 'high');
});

test('effortsFor: 目录有就用它；第三方/Haiku 没有；Claude/Codex 没写用兜底', async () => {
  const { effortsFor, EFFORTS, CODEX_EFFORTS } = await import('./chat.js');
  assert.deepEqual(effortsFor('claude', { value: 'opus', efforts: ['low', 'max'] }), ['low', 'max']);
  assert.deepEqual(effortsFor('claude', { value: 'opus', model: 'claude-opus-5-5' }), EFFORTS);
  assert.deepEqual(effortsFor('claude', { value: 'haiku', model: 'claude-haiku-5-5' }), []);
  assert.deepEqual(effortsFor('codex', { value: 'gpt-x', model: 'gpt-x' }), CODEX_EFFORTS);
  assert.deepEqual(effortsFor('claude', { value: 'glm', section: 'provider', model: 'glm' }), []);
  assert.deepEqual(effortsFor('codex', undefined), CODEX_EFFORTS);
  assert.deepEqual(effortsFor('codex', { value: 'gpt-6.3-astra', efforts: ['high', 'persistent'] }), ['high', 'persistent']);
  assert.ok(!effortsFor('codex', { value: 'gpt-6.3-astra' }).includes('persistent'));
  assert.deepEqual(effortsFor('agy', { value: 'g3', efforts: ['low', 'high'] }), ['low', 'high']);
});

test('agy changes model before the refreshed menu arrives without borrowing effort', async () => {
  const { effortOption, effortsFor } = await import('./chat.js');
  const old = [{ value: 'neon', default: true, efforts: ['high', 'xhigh'] }];
  const id = 'gemini-pro-orchestrator-neon';
  assert.deepEqual(effortsFor('agy', effortOption('agy', old, null, id)), []);
  const updated = [...old, { value: id, efforts: [] }];
  assert.deepEqual(effortsFor('agy', effortOption('agy', updated, id, id)), []);
  assert.deepEqual(effortsFor('agy', effortOption('agy', updated, 'neon', 'neon')), ['high', 'xhigh']);
});

test('AGY_COMMANDS and slashAction for agy', async () => {
  const { AGY_COMMANDS, AGY_ACTIONS } = await import('./chat.js');
  for (const c of ['/clear', '/new', '/model', '/resume', '/usage', '/context', '/status', '/mcp', '/plugins', '/agents', '/skills', '/hooks', '/permissions', '/diff', '/rename', '/login', '/logout', '/share', '/export', '/compact', '/fast', '/goal', '/planning', '/grill-me', '/schedule', '/tasks', '/add-dir', '/btw']) {
    assert.ok(AGY_COMMANDS.includes(c), `missing ${c}`);
  }
  assert.equal(AGY_ACTIONS['/permissions'], 'mode');
  // UI-handled commands
  assert.equal(slashAction('/model', 'agy'), 'model');
  assert.equal(slashAction('/swarm board', 'agy'), 'swarm_board');
  assert.equal(slashAction('/swarm board --channel ui', 'agy'), 'swarm_board');
  assert.equal(slashAction('/swarm board extra', 'agy'), null);
  assert.equal(slashAction('/swarm board', 'codex'), null);
  assert.equal(slashAction('/resume', 'agy'), 'history');
  assert.equal(slashAction('/usage', 'agy'), 'usage');
  assert.equal(slashAction('/context', 'agy'), 'usage');
  assert.equal(slashAction('/status', 'agy'), 'status');
  assert.equal(slashAction('/mcp', 'agy'), 'config');
  assert.equal(slashAction('/hooks', 'agy'), 'config');
  assert.equal(slashAction('/plugins', 'agy'), 'plugins');
  assert.equal(slashAction('/agents', 'agy'), 'subagents');
  assert.equal(slashAction('/skills', 'agy'), 'skills');
  assert.equal(slashAction('/permissions', 'agy'), 'mode');
  assert.equal(slashAction('/tasks', 'agy'), 'agents');
  assert.equal(slashAction('/diff', 'agy'), 'git');
  assert.equal(slashAction('/rename', 'agy'), 'rename');
  assert.equal(slashAction('/login', 'agy'), 'login');
  assert.equal(slashAction('/logout', 'agy'), 'login');
  assert.equal(slashAction('/share', 'agy'), 'share');
  assert.equal(slashAction('/export', 'agy'), 'outline');
  // Native agy prompt/workflow commands pass through
  for (const pass of ['/clear', '/new', '/compact', '/fast', '/goal', '/planning', '/grill-me', '/schedule', '/btw what', '/model gemini', '/rename foo']) {
    assert.equal(slashAction(pass, 'agy'), null, `${pass} should pass through`);
  }
  // AGY-only commands are not intercepted for Claude
  assert.equal(slashAction('/planning', 'claude'), null);
  assert.equal(slashAction('/worktree', 'agy'), null);
});

test('groupModelOptions and modelView with model groups', async () => {
  const { groupModelOptions } = await import('./chat.js');
  const flat = [{ value: 'a', label: 'A' }, { value: 'b', label: 'B' }];
  assert.deepEqual(groupModelOptions(flat), [{ group: null, groupName: null, options: flat }]);

  const grouped = [
    { value: 'group:gemini', label: 'Gemini 3 Pro (Group)', group: 'gemini', group_name: 'Gemini', is_group: true, models: ['gemini-3-pro-high', 'gemini-3-pro-low'] },
    { value: 'gemini-3-flash', label: 'Gemini 3 Flash', group: 'gemini', group_name: 'Gemini' },
    { value: 'group:claude', label: 'Claude Pool', group: 'claude', group_name: 'Claude', is_group: true },
  ];
  const gs = groupModelOptions(grouped);
  assert.equal(gs.length, 2);
  assert.equal(gs[0].groupName, 'Gemini');
  assert.equal(gs[0].options.length, 2);
  assert.equal(gs[1].groupName, 'Claude');
  assert.equal(gs[1].options.length, 1);

  // Selecting a group option doesn't produce a false mismatch when actual_model differs
  const mv1 = modelView({ model: 'group:gemini', actual_model: 'gemini-3-pro-high', model_chosen: true }, grouped);
  assert.deepEqual(mv1, { checked: 'group:gemini', label: 'Gemini 3 Pro (Group)', pending: false, mismatch: null });
  const mv2 = modelView({ model: 'group:claude', actual_model: 'claude-sonnet-4-5', model_chosen: true }, grouped);
  assert.deepEqual(mv2, { checked: 'group:claude', label: 'Claude Pool', pending: false, mismatch: null });
});

test('limitResetAt picks weekly over 5-hour when weekly limit is exhausted or authoritative', () => {
  const fiveIso = '2026-12-03T18:00:00Z';
  const weekIso = '2026-12-07T03:00:00Z';
  const weekMs = Date.parse(weekIso);
  // 1. 后端直接给了 resetAt（例如 rate_limit_event 的周额度重置时间），不被旧的 5 小时缓存误导
  assert.equal(
    limitResetAt({
      limits: { five_hour: { used: 40, resets_at: fiveIso }, seven_day: { used: 90, resets_at: weekIso } },
      resetAt: weekMs,
      resumeAt: weekMs + 60_000,
    }),
    weekMs,
  );
  // 2. 没有 resetAt 但有 resumeAt（旧记录恢复）：匹配接近 resumeAt 的窗口（7 天），否则直接用 resumeAt
  assert.equal(
    limitResetAt({
      limits: { five_hour: { used: 40, resets_at: fiveIso }, seven_day: { used: 90, resets_at: weekIso } },
      resumeAt: weekMs + 60_000,
    }),
    weekIso,
  );
  assert.equal(
    limitResetAt({
      limits: { five_hour: { used: 40, resets_at: fiveIso } },
      resumeAt: weekMs + 60_000,
    }),
    weekMs + 60_000,
  );
  // 3. TUI 模式：5 小时和 7 天都满时取更晚的（7 天），不再因为 find 顺序误选 5 小时
  assert.equal(
    limitResetAt({
      limits: { five_hour: { used: 100, resets_at: fiveIso }, seven_day: { used: 100, resets_at: weekIso } },
    }),
    weekIso,
  );
  // 4. TUI 模式：仅周额度满时取 7 天
  assert.equal(
    limitResetAt({
      limits: { five_hour: { used: 35, resets_at: fiveIso }, seven_day: { used: 100, resets_at: weekIso } },
    }),
    weekIso,
  );
  // 5. TUI 模式：用量缓存略旧（周额度 98%，5 小时 35%）时取 7 天
  assert.equal(
    limitResetAt({
      limits: { five_hour: { used: 35, resets_at: fiveIso }, seven_day: { used: 98, resets_at: weekIso } },
    }),
    weekIso,
  );
  // 6. TUI 模式：5 小时刚重置完（null）且周额度未满（40%）时不拿 7 天兜底
  assert.equal(
    limitResetAt({
      limits: { five_hour: null, seven_day: { used: 40, resets_at: weekIso } },
    }),
    null,
  );
  // 7. TUI 模式：仅 5 小时满时取 5 小时
  assert.equal(
    limitResetAt({
      limits: { five_hour: { used: 100, resets_at: fiveIso }, seven_day: { used: 40, resets_at: weekIso } },
    }),
    fiveIso,
  );
});

test('estTokens counts CJK per char and latin per 4 chars', () => {
  assert.equal(estTokens(''), 0);
  assert.equal(estTokens(null), 0);
  assert.equal(estTokens('abcd'), 1);
  assert.equal(estTokens('导出加'), 3);
  assert.equal(estTokens('导出 csv'), 3);
  assert.ok(estTokens({ file_path: '/a/b.rs' }) > 0);
});

test('contextSegments only counts what is after the last compaction and keeps group keys', () => {
  const items = [
    { k: 'user', key: 'u0', text: '很早以前的话' },
    { k: 'divider', key: 'd', kind: 'compact' },
    { k: 'summary', key: 's', text: 'summary of earlier work' },
    { k: 'user', key: 'u1', text: '加 CSV', images: 1 },
    { k: 'assistant', key: 'a1', blocks: [
      { t: 'thinking', text: 'think about it' },
      { t: 'tool_use', id: 't1', name: 'Read', input: { file_path: 'src/export.rs' } },
      { t: 'tool_use', id: 't2', name: 'Grep', input: { pattern: 'x' } },
      { t: 'text', text: 'done' },
    ] },
    { k: 'tool_result', key: 'r1', tool_use_id: 't1', content: 'x'.repeat(400), is_error: false, images: 0 },
  ];
  const { segs, compacted } = contextSegments(items);
  assert.equal(compacted, true);
  assert.ok(!segs.some((s) => s.key === 'u0'));
  assert.deepEqual(segs.map((s) => s.cat), ['compact', 'user', 'think', 'read', 'search', 'text']);
  const read = segs.find((s) => s.id === 't1');
  const grep = segs.find((s) => s.id === 't2');
  assert.equal(read.key, grep.key, 'grouped calls share the row key');
  assert.ok(read.tok > 100, 'result content is counted');
  assert.equal(grep.run, true, 'no result yet = running');
  assert.ok(segs.find((s) => s.cat === 'user').tok >= 1500, 'images count');
});

test('fitSegments scales to the reported total', () => {
  const segs = [{ id: 'a', tok: 100 }, { id: 'b', tok: 300 }];
  assert.deepEqual(fitSegments(segs, 0), { segs, base: 0, total: 400 });
  const up = fitSegments(segs, 1000);
  assert.equal(up.base, 600);
  assert.equal(up.total, 1000);
  const down = fitSegments(segs, 200);
  assert.equal(down.base, 16);
  assert.ok(down.segs.reduce((n, s) => n + s.tok, 0) <= 200);
});

test('segmentCats sums and sorts', () => {
  assert.deepEqual(segmentCats([{ cat: 'read', tok: 5 }, { cat: 'run', tok: 9 }, { cat: 'read', tok: 6 }], 3), [['read', 11], ['run', 9], ['base', 3]]);
  assert.equal(ctxToolCat('mcp__github__x'), 'mcp');
  assert.equal(ctxToolCat('Whatever'), 'other');
});

test('popoverLayout constrains maxHeight above tall composer and falls back to tools bar when cramped', () => {
  // 正常短文本：上方空间充足，维持默认 bottom 和 560px 上限
  assert.deepEqual(
    popoverLayout({ viewTop: 48, viewportHeight: 900, composerTop: 780, composerBottom: 886, toolsTop: 840 }),
    { bottom: undefined, maxHeight: 560 },
  );

  // 长文本把输入框撑高：上方剩余 358px（>= 220），贴着输入框上沿并把最大高度限在 .chat-view 顶部以内
  assert.deepEqual(
    popoverLayout({ viewTop: 48, viewportHeight: 800, composerTop: 420, composerBottom: 786, toolsTop: 740 }),
    { bottom: undefined, maxHeight: 358 },
  );

  // 长文本 + 矮窗口/分屏：输入框上方只剩 148px（< 220），改贴底部工具栏上沿并限高在可见区内
  assert.deepEqual(
    popoverLayout({ viewTop: 48, viewportHeight: 550, composerTop: 210, composerBottom: 536, toolsTop: 490 }),
    { bottom: 52, maxHeight: 385 },
  );

  // visualViewport 有顶部偏移（移动端键盘弹起等）：以更高的顶边为准，不顶出视口
  assert.deepEqual(
    popoverLayout({ viewTop: 0, viewportTop: 120, viewportHeight: 420, composerTop: 240, composerBottom: 520, toolsTop: 480 }),
    { bottom: 46, maxHeight: 294 },
  );
});

test('agy native media uses the ACP limit without restricting ordinary files', async () => {
  const { agyMedia, attachmentLimit, newSubmitId } = await import('./chat.js');
  for (const name of ['manual.PDF', 'movie.mp4', 'voice.wav']) {
    assert.ok(agyMedia('agy', name));
    assert.equal(attachmentLimit('agy', { name }), 20 * 1024 ** 2);
    assert.equal(attachmentLimit('codex', { name }), 100 * 1024 ** 2);
  }
  assert.equal(attachmentLimit('agy', { name: 'log.txt' }), 100 * 1024 ** 2);
  assert.notEqual(newSubmitId(), newSubmitId());
});

test('Codex resend can reuse the first rollout key even across an empty snapshot', () => {
  const old = { k: 'user', key: 'r:3:0', text: 'before' };
  const cut = { known: new Set([old.key]), key: old.key, original: old.text, text: 'after', sessionId: 'a' };
  assert.equal(editArrived(cut, [old], 'a'), false);
  assert.equal(editArrived(cut, [], 'b'), false);
  assert.equal(editArrived(cut, [old], 'b'), false);
  assert.equal(editArrived(cut, [{ ...old, text: 'after' }], 'b'), true);
  assert.equal(editArrived({ ...cut, text: old.text }, [old], 'b'), true);
  assert.equal(editArrived(cut, [{ ...old, key: 'new' }], 'b'), true);
});

test('applyEvent keeps itemsSessionId pinned to the snapshot until reset replaces items', () => {
  const old = { k: 'user', key: 'r:12:0', text: 'same', images: 1 };
  let s = applyEvent(EMPTY, 'snapshot', { status: { phase: 'idle', session_id: 'old-sid' }, start: 0, total: 1, items: [old] });
  assert.equal(s.itemsSessionId, 'old-sid');
  const cut = { known: new Set([old.key]), key: old.key, original: old.text, text: old.text, sessionId: 'old-sid' };
  // status 事件先于 reset/snapshot 到达并切到新会话：items 仍是旧会话的，不应提前判定 editArrived
  s = applyEvent(s, 'status', { phase: 'running', session_id: 'new-sid' });
  assert.equal(s.status.session_id, 'new-sid');
  assert.equal(s.itemsSessionId, 'old-sid');
  assert.equal(editArrived(cut, s.items, s.itemsSessionId), false);
  // reset 拉到新会话空快照后，itemsSessionId 切到新会话，仍未到达
  s = applyEvent(s, 'snapshot', { status: { phase: 'running', session_id: 'new-sid' }, start: 0, total: 0, items: [] });
  assert.equal(s.itemsSessionId, 'new-sid');
  assert.equal(editArrived(cut, s.items, s.itemsSessionId), false);
  // 新会话写入重发的用户消息（复用 r:12:0）：此时才算到达
  s = applyEvent(s, 'items', { start: 0, items: [old] });
  assert.equal(s.itemsSessionId, 'new-sid');
  assert.equal(editArrived(cut, s.items, s.itemsSessionId), true);
});

test('assistant reply projection merges actual messages chronologically without mutating the transcript', async () => {
  const { mergeReplyFeed } = await import('./assistantReplies.js');
  const { mk } = { mk: (key, sec) => ({ k: 'user', key, ts: new Date(sec * 1000).toISOString() }) };
  const lead = mk('a', 40);
  const end = mk('b', 60);
  const root = [lead, end];
  const msg = (child, key, sec, role) => ({ child, message_key: key, stamp: sec * 1000, role, ts: new Date(sec*1000).toISOString(), text: key });
  const hidden = msg('r1', 'old', 10, 'user');
  const question = msg('r2', 'q', 50, 'user');
  const answer = msg('r2', 'a', 55, 'assistant');
  const merged = mergeReplyFeed(root, [answer, hidden, question, answer], true);
  assert.deepEqual(merged.map((x) => x.k), ['user', 'reply_message', 'reply_message', 'user']);
  assert.deepEqual(merged.slice(1, 3).map((x) => x.role), ['user', 'assistant']);
  assert.equal(merged[0], lead);
  assert.deepEqual(root, [lead, end]);
  assert.equal(mergeReplyFeed(root, [hidden], false)[0].text, 'old');
});

test('chat fallback GET cannot supersede streamed items, reconnect snapshots or a newer GET', async () => {
  const { chatSnapshotRecovery } = await import('./chatEvents.js');
  const reads = [];
  let state = EMPTY;
  let error;
  const { receive, cancel } = chatSnapshotRecovery(
    () => new Promise((resolve, reject) => reads.push({ resolve, reject })),
    (event) => { state = applyEvent(state, event.type, event.data); },
    (e) => { error = e; },
  );
  const status = { session_id: 'agy-1', phase: 'idle' };
  const empty = { status, items: [], start: 0, total: 0 };
  const fresh = { ...empty, items: [{ k: 'user', key: 'g:0:0', text: '在吗' }], total: 1 };
  receive('snapshot', empty);
  const late = receive('reset');
  receive('items', fresh);
  reads[0].resolve(empty);
  await late;
  assert.deepEqual(state.items, fresh.items);

  const partial = receive('reset');
  receive('snapshot', fresh);
  reads[1].resolve(empty);
  await partial;
  assert.deepEqual(state.items, fresh.items);

  const old = receive('reset');
  const current = receive('reset');
  reads[3].resolve(fresh);
  await current;
  reads[2].resolve(empty);
  await old;
  assert.deepEqual(state.items, fresh.items);

  const gone = receive('reset');
  cancel();
  reads[4].reject(new Error('closed'));
  await gone;
  assert.equal(error, null);
});

test('status-only traffic still permits recovery, explicit clearing and session changes', async () => {
  const { chatSnapshotRecovery } = await import('./chatEvents.js');
  let state = EMPTY;
  let resolve;
  const { receive } = chatSnapshotRecovery(
    () => new Promise((done) => { resolve = done; }),
    (event) => { state = applyEvent(state, event.type, event.data); },
    (e) => assert.equal(e, null),
  );
  const status = { session_id: 'agy-1', phase: 'idle' };
  const empty = { status, items: [], start: 0, total: 0 };
  const read = receive('reset');
  receive('status', { ...status, phase: 'running' });
  receive('status', status);
  resolve({ status: { ...status, phase: 'running' }, items: [{ key: 'a' }], start: 0, total: 1 });
  await read;
  assert.deepEqual(state.items, [{ key: 'a' }]);
  assert.equal(state.status.phase, 'idle');
  const clear = receive('reset');
  resolve(empty);
  await clear;
  assert.deepEqual(state.items, []);
  const switched = receive('reset');
  receive('status', status);
  resolve({ ...empty, status: { session_id: 'agy-2', phase: 'running' } });
  await switched;
  assert.equal(state.itemsSessionId, 'agy-2');
  assert.equal(state.status.phase, 'running');
});

test('a future batch never occupies earlier slots, and a late prefix heals it at the right offsets', () => {
  const status = { session_id: 'agy-a', phase: 'idle' };
  const base = applyEvent(EMPTY, 'snapshot', { status, items: [], start: 0, total: 0 });
  const u = { k: 'user', key: 'g:3:0', text: '在吗' };
  const a = { k: 'assistant', key: 'g:4:0', blocks: [{ t: 'text', text: '在的' }] };
  const turn = { k: 'turn', key: 'g:5:0', ms: 5116 };
  const earlier = [{ key: 'g:0:0' }, { key: 'g:1:0' }, { key: 'g:2:0' }];
  let s = applyEvent(base, 'items', { start: 3, items: [u, a, turn] });
  assert.strictEqual(s.items, base.items);
  assert.equal(s.total, 0);
  const { request } = s.gap;
  s = applyEvent(s, 'items', { start: 0, items: earlier.slice(0, 2) });
  assert.strictEqual(s.gap.request, request);
  assert.equal(s.items.length, 2);
  s = applyEvent(s, 'items', { start: 2, items: earlier.slice(2) });
  assert.deepEqual(s.items, [...earlier, u, a, turn]);
  assert.equal(s.total, 6);
  assert.equal(s.gap, null);
  assert.strictEqual(applyEvent(s, 'fillGap', { request, snapshot: { status, start: 0, items: earlier } }), s);
});

test('gap read preserves visible history and status, then replays only contiguous cached items', () => {
  const status = { session_id: 'agy-a', phase: 'idle' };
  let s = applyEvent(EMPTY, 'snapshot', { status, items: [{ key: '10' }], start: 10, total: 11 });
  s = applyEvent(s, 'items', { start: 15, items: [{ key: '15' }] });
  const { request } = s.gap;
  s = applyEvent(s, 'items', { start: 13, items: [{ key: '13', text: '旧' }] });
  s = applyEvent(s, 'items', { start: 13, items: [{ key: '13', text: '新' }] });
  s = applyEvent(s, 'older', { start: 8, items: [{ key: '8' }, { key: '9' }] });
  s = applyEvent(s, 'items', { start: 10, items: [{ key: '10', text: '保留' }] });
  s = applyEvent(s, 'status', { ...status, phase: 'running' });
  assert.strictEqual(s.gap.request, request);
  const snapshot = { status, start: 10, items: [{ key: '10', text: '过期' }, { key: '11' }, { key: '12' }, { key: '13', text: '过期' }] };
  s = applyEvent(s, 'fillGap', { request, snapshot });
  assert.deepEqual(s.items.map((x) => x.key), ['8', '9', '10', '11', '12', '13']);
  assert.equal(s.items[2].text, '保留');
  assert.equal(s.items[5].text, '新');
  assert.equal(s.status.phase, 'running');
  assert.strictEqual(s.gap.request, request);
  s = applyEvent(s, 'items', { start: 14, items: [{ key: '14' }] });
  assert.deepEqual(s.items.slice(-2), [{ key: '14' }, { key: '15' }]);
  assert.equal(s.total, 16);
  assert.equal(s.gap, null);
});

test('a gap is tied to one live session; resets and newer snapshots revoke any outstanding read', () => {
  const status = { session_id: 'agy-a', phase: 'running' };
  const current = { status, items: [{ key: 'a' }], start: 0, total: 1 };
  const base = applyEvent(EMPTY, 'snapshot', current);
  const gap = applyEvent(base, 'items', { start: 2, items: [{ key: 'c' }] });
  const { request } = gap.gap;
  const other = { ...status, session_id: 'agy-b' };
  const snapshot = { status, start: 1, items: [{ key: 'b' }] };
  for (const wrong of [{ ...snapshot, status: other }, { ...snapshot, start: 9 }, { ...snapshot, start: 0, items: [] }, null]) {
    assert.strictEqual(applyEvent(gap, 'fillGap', { request, snapshot: wrong }), gap);
  }
  for (const next of [applyEvent(gap, 'status', other), applyEvent(gap, 'snapshot', current), applyEvent(gap, 'reset')]) {
    assert.ok(!next.gap);
    assert.strictEqual(applyEvent(next, 'fillGap', { request, snapshot }), next);
  }
  const cleared = applyEvent(gap, 'snapshot', { status, items: [], start: 0, total: 0 });
  const again = applyEvent(cleared, 'items', { start: 2, items: [{ key: 'c2' }] });
  assert.notStrictEqual(again.gap.request, request);
  assert.strictEqual(applyEvent(again, 'fillGap', { request, snapshot }), again);
  const switching = applyEvent(applyEvent(base, 'status', other), 'items', { start: 2, items: [{ key: 'other' }] });
  const late = { request: switching.gap.request, snapshot: { ...snapshot, status: other } };
  assert.strictEqual(applyEvent(switching, 'fillGap', late), switching);
});

test('gap queue is bounded without constructing sparse arrays, including malformed offsets', () => {
  const base = applyEvent(EMPTY, 'snapshot', { start: 0, status: { session_id: 'a' }, items: [{ key: 'a' }] });
  for (const start of [-1, 0.5, NaN, undefined, Number.MAX_SAFE_INTEGER]) {
    assert.strictEqual(applyEvent(base, 'items', { start, items: [{ key: 'bad' }] }), base);
  }
  const batch = Array.from({ length: 500 }, (_, i) => ({ key: String(i) }));
  let s = applyEvent(base, 'items', { start: 1000000000, items: batch });
  assert.equal(s.gap.queued.size, 64);
  const { request } = s.gap;
  for (let i = 0; i < 500; i++) {
    s = applyEvent(s, 'items', { start: 1000000000, items: [{ key: String(i) }] });
  }
  assert.strictEqual(s.gap.request, request);
  assert.equal(s.gap.queued.size, 64);
  assert.equal(s.gap.queued.get(1000000000).key, '499');
  assert.strictEqual(s.items, base.items);
  s = applyEvent(s, 'items', { start: 2, items: [{ key: 'c' }] });
  assert.equal(s.gap.queued.size, 64);
  s = applyEvent(s, 'items', { start: 1, items: [{ key: 'b' }] });
  assert.deepEqual(s.items.map((x) => x.key), ['a', 'b', 'c']);
});

const stopped = {
  scope: 'computer:instance:agent:session', turn: 't1', user: 'u1', ack: true, interrupt: 'old',
};
const readyTurn = {
  scope: stopped.scope, connected: true, draft: false, lastUser: stopped.user,
  status: { agent: 'agy', session_id: 'session', phase: 'idle', stopped_turn: 't1' },
};

test('continue requires a local gesture, HTTP success, and the matching engine receipt in either order', () => {
  assert.equal(continueState(null, readyTurn), 'clear');
  assert.equal(continueState({ ...stopped, ack: false }, readyTurn), 'stopping');
  const running = { ...readyTurn, status: { session_id: 'session', phase: 'running', stop_turn: 't1' } };
  assert.equal(continueState(stopped, running), 'stopping');
  assert.equal(continueState(stopped, readyTurn), 'ready');
  for (const stopped_turn of [null, undefined, 't2']) {
    assert.equal(continueState(stopped, { ...readyTurn, status: { ...readyTurn.status, stopped_turn } }), 'clear');
  }
});

test('continue clears on context, transport, sender, queue, approval, quota, or lifecycle changes', () => {
  for (const patch of [{ scope: 'another' }, { connected: false }, { lastUser: 'u2' }]) {
    assert.equal(continueState(stopped, { ...readyTurn, ...patch }), 'clear');
  }
  for (const patch of [
    { phase: 'detached' }, { phase: 'approval' }, { phase: 'tui' }, { phase: 'running', stop_turn: 't2' },
    { pending: { id: 'p1' } }, { dialog: {} }, { limit: {} }, { retry: {} }, { loading: true }, { session_id: null },
    { queued: ['queued'] }, { later: [{ text: 'next' }] }, { error: 'failure' }, { codex_quota: true }, { agy_quota: {} },
  ]) {
    assert.equal(continueState(stopped, { ...readyTurn, status: { ...readyTurn.status, ...patch } }), 'clear');
  }
});

test('an empty draft restores continue; Claude additionally requires a fresh interruption record', () => {
  assert.equal(continueState(stopped, { ...readyTurn, draft: true }), 'draft');
  assert.equal(continueState(stopped, readyTurn), 'ready');
  const claude = { ...readyTurn, status: { ...readyTurn.status, agent: 'claude', caps: { sdk: true } } };
  assert.equal(continueState(stopped, claude), 'wait');
  assert.equal(continueState(stopped, { ...claude, lastInterrupt: 'old' }), 'wait');
  assert.equal(continueState(stopped, { ...claude, lastInterrupt: 'new' }), 'ready');
  assert.equal(continueState(stopped, { ...claude, lastInterrupt: 'new', status: { ...claude.status, caps: {} } }), 'wait');
  assert.equal(continueState(stopped, { ...readyTurn, status: { ...readyTurn.status, agent: 'codex' } }), 'ready');
});

const streaming = { agent: 'codex', session_id: 'one', phase: 'running', preview: '准备检查', preview_md: true };
const cleared = { ...streaming, preview: null };
const question = { k: 'user', text: '请检查' };
const answer = { k: 'assistant', blocks: [{ t: 'text', text: '准备检查文件。' }] };
const inProgress = applyEvent(EMPTY, 'snapshot', { status: streaming, items: [question], total: 1 });

test('Codex keeps the last preview through completion until the transcript arrives', () => {
  let state = applyEvent(inProgress, 'status', cleared);
  assert.equal(state.pendingPreview.preview, streaming.preview);
  const held = state.pendingPreview;
  state = applyEvent(state, 'status', { ...cleared, phase: 'idle' });
  assert.equal(state.pendingPreview, held);
  state = applyEvent(state, 'items', { start: 1, items: [answer] });
  assert.equal(state.pendingPreview, null);
  assert.deepEqual(state.items, [question, answer]);
});

test('Codex deduplicates only against current output when transcript arrives first', () => {
  assert.equal(previewVisible([answer, question], streaming), true);
  assert.equal(previewVisible([question, answer], streaming), false);
  const state = applyEvent(inProgress, 'items', { start: 1, items: [answer] });
  assert.equal(applyEvent(state, 'status', cleared).pendingPreview, null);
});

test('Codex pending preview expires and cannot leak into another reply or session', () => {
  const state = applyEvent(inProgress, 'status', cleared);
  for (const status of [streaming, { ...cleared, session_id: 'two' }, { ...cleared, phase: 'detached' }]) {
    assert.equal(applyEvent(state, 'status', status).pendingPreview, null);
  }
  for (const item of [question, { k: 'interrupt' }, { k: 'turn' }, { k: 'error' }]) {
    assert.equal(applyEvent(state, 'items', { start: 1, items: [item] }).pendingPreview, null);
  }
  assert.equal(applyEvent(state, 'expirePreview', state.pendingPreview).pendingPreview, null);
  assert.equal(applyEvent(state, 'expirePreview', {}).pendingPreview, state.pendingPreview);
});

test('Claude preview survives tool-only events and a gap until the queued text becomes visible', () => {
  const status = { ...streaming, agent: 'claude' };
  let state = applyEvent(EMPTY, 'snapshot', { status, items: [question], total: 1 });
  state = applyEvent(state, 'status', { ...status, preview: null });
  state = applyEvent(state, 'items', { start: 2, items: [answer] });
  assert.equal(state.pendingPreview.preview, status.preview);
  assert.deepEqual(state.items, [question]);
  state = applyEvent(state, 'items', { start: 1, items: [{ k: 'assistant', blocks: [{ t: 'tool_use' }] }] });
  assert.equal(state.pendingPreview, null);
  assert.equal(state.items[2], answer);
  assert.equal(previewVisible([answer, question], status), true);
});

test('Antigravity streams in-place without a preview and retains the answer on idle', () => {
  const status = { agent: 'agy', phase: 'running' };
  let state = applyEvent(EMPTY, 'snapshot', { status, items: [question], total: 1 });
  state = applyEvent(state, 'items', { start: 1, items: [{ k: 'assistant', blocks: [{ t: 'text', text: '准备' }] }] });
  state = applyEvent(state, 'items', { start: 1, items: [answer] });
  state = applyEvent(state, 'status', { ...status, phase: 'idle' });
  assert.deepEqual(state.items, [question, answer]);
  assert.ok(!state.pendingPreview);
});

test('Codex async questions stay actionable through tool output and return to history after a reply', () => {
  const ask = { k: 'assistant', key: 'r:1', blocks: [{ t: 'text', text: '场景？', questions: [
    { question: '场景？', options: [{ label: '新购' }, { label: '续费' }] },
    { question: '备注？', options: [] },
  ] }] };
  const tail = [{ k: 'tool_result' }, { k: 'assistant', blocks: [{ t: 'text', text: '继续执行' }] }, { k: 'turn' }];
  const items = [ask, ...tail];
  const card = asyncQuestionCard(items);
  assert.deepEqual(card.items, tail);
  const qs = card.pending.input.questions;
  const answers = questionAnswers(qs, { 0: { labels: ['新购', '续费'] }, 1: { other: '仅限首月' } }, { arrays: true });
  assert.equal(asyncQuestionText(qs, answers), '1. 场景？\n新购、续费\n\n2. 备注？\n仅限首月');
  assert.equal(asyncQuestionCard([...items, { k: 'user', mid: true }]), null);
  assert.equal(asyncQuestionCard([...items, { k: 'interrupt' }]), null);
  assert.equal(asyncQuestionCard(tail), null);
  assert.equal(items[0].blocks[0].text, '场景？');
});

test('command approvals distinguish one-time approval, session approval, decline and stop', () => {
  const opts = (availableDecisions) => commandChoices('codex', { tool: 'Bash', input: { availableDecisions } });
  assert.deepEqual(opts(null), { allow: true, session: true, deny: true, stop: false });
  assert.deepEqual(opts(['accept', 'cancel']), { allow: true, session: false, deny: false, stop: true });
  assert.deepEqual(opts([{ acceptWithExecpolicyAmendment: {} }, 'decline']), { allow: false, session: false, deny: true, stop: false });
  assert.deepEqual(commandChoices('claude', { tool: 'Bash', input: { availableDecisions: [] } }), opts(null));
});

test('Codex sign-in follows only the requested attempt, including re-login', async () => {
  const { isRemoteLogin, loginProgress } = await import('./codexLogin.js');
  const setup = { switched: false, login_required: false, login: { id: 'a', state: 'ok' } };
  assert.equal(loginProgress('a', setup.login).state, 'ok');
  assert.equal(loginProgress('a', { login_id: 'a', state: 'running' }).state, 'running');
  for (const other of [null, { id: 'b', state: 'ok' }, { login_id: 'b', state: 'running' }]) {
    assert.equal(loginProgress('a', other).error, 'CODEX_LOGIN_EXPIRED');
  }
  const prev = { login_id: 'a', state: 'running', url: 'https://auth.openai.com/oauth/authorize?state=1', callback_sent: true };
  const expired = loginProgress('a', {}, prev);
  assert.equal(expired.error, 'CODEX_LOGIN_EXPIRED');
  assert.equal(expired.url, prev.url);
  assert.equal(expired.callback_sent, false);
  const failed = loginProgress('a', { login_id: 'a', state: 'failed', error: 'boom' }, prev);
  assert.equal(failed.url, prev.url);
  assert.equal(isRemoteLogin(true, { hostname: '127.0.0.1' }, false), true);
  assert.equal(isRemoteLogin(false, { hostname: '192.168.1.5' }, true), false);
  assert.equal(isRemoteLogin(false, { hostname: 'localhost' }, false), false);
  assert.equal(isRemoteLogin(false, { hostname: '192.168.1.5' }, false), true);
});

test('技能候选按精确、前缀、包含、忽略分隔符和说明匹配，保留首个来源', () => {
  const items = [
    { name: '$read', description: 'PDF 文档', source: 'codex_team' },
    { name: '$p-d-f' }, { name: '$to-pdf' }, { name: '$pdf-tools' },
    { name: '$pdf', source: 'codex_repo' }, { name: '$pdf', source: 'codex_user' },
    { name: '/pdf' },
  ];
  const hits = commandMatches(items, '$PDF');
  assert.deepEqual(hits.map(c => c.name), ['$pdf', '$pdf-tools', '$to-pdf', '$p-d-f', '$read']);
  assert.equal(hits[0].source, 'codex_repo');
  assert.equal(commandMatches(items, '$文档')[0].name, '$read');
  const many = Array.from({ length: 50 }, (_, i) => ({ name: '/cmd' + i }));
  const skill = { name: '/draw', source: 'project_skill' };
  assert.equal(commandMatches([...many, skill], '/', true)[0], skill);
  assert.equal(commandMatches([...many, skill], '/draw')[0], skill);
});

test('重复打开命令菜单不叠加触发符', () => {
  assert.deepEqual(assistTrigger('/abc 内容', 7, '/'), { text: '/abc 内容', caret: 4 });
});

test('中文句中引用技能只消耗搜索词，保留两侧正文', () => {
  assert.equal(skillAt('$HOME', 5), null);
  assert.deepEqual(skillAt('请用$pd读', 5), { start: 2, q: 'pd' });
  assert.deepEqual(consumeSkillQuery('请用$pd读', 2, 5), { text: '请用读', caret: 2 });
  assert.deepEqual(skillAt('请用/读', 4, 'claude'), { start: 2, q: '读' });
  assert.deepEqual(consumeSkillQuery('请用/读文档', 2, 4), { text: '请用文档', caret: 2 });
  assert.equal(skillAt('a/b', 3, 'agy'), null);
  assert.equal(skillAt('价格$10', 5), null);
});

test('技能标签只标记目录中存在的引用，移除单个引用保留其余正文', () => {
  const catalog = new Map([['$pdf','PDF'], ['/draw','Draw']]);
  const text = '用 $pdf 和 $pdf 还有 $HOME';
  const refs = skillRefs(text, catalog);
  assert.equal(refs.length, 2);
  assert.deepEqual(removeSkill(text, refs[1], 14), { text: '用 $pdf 和 还有 $HOME', caret: 9 });
  assert.deepEqual(skillRefs('/draw 内容', catalog).map(r => r.name), ['/draw']);
  assert.deepEqual(skillRefs('路径 /draw 和 x$pdf', catalog), []);
});

import { authLink, filteredTools, needsLogin, toolSuggestion, withInstructions } from './codexTools.js';

test('Codex management shortcuts do not replace other agents’ settings', () => {
  assert.equal(slashAction('/hooks', 'codex'), 'advanced');
  assert.equal(slashAction('/experimental', 'codex'), 'advanced');
  assert.equal(slashAction('/mcp', 'codex'), 'connections');
  assert.equal(slashAction('/mcp', 'claude'), 'config');
  assert.equal(slashAction('/mcp args', 'codex'), null);
});

test('tool suggestions only offer a search in the current exchange', () => {
  const assistant = text => ({ k: 'assistant', blocks: [{ t: 'text', text }] });
  const request = assistant('需要先安装 Figma 插件才能继续');
  assert.deepEqual(toolSuggestion([request]), { tab: 'market', query: 'Figma' });
  assert.equal(toolSuggestion([request, { k: 'user', text: '重新开始' }]), null);
  assert.equal(toolSuggestion([request, assistant('任务完成')]), null);
  assert.equal(toolSuggestion([{ k: 'user', text: '安装 Figma 插件' }]), null);
  assert.equal(toolSuggestion([assistant('MCP 服务需要登录')]).tab, 'connections');
});

test('instructions do not turn shell commands or slash actions into messages', () => {
  assert.equal(withInstructions('question', ' short ', 'Instructions'), 'question\n\nInstructions\nshort');
  for (const body of ['!pwd', '/new', '/review HEAD']) assert.equal(withInstructions(body, 'short', 'Rules'), body);
  assert.equal(withInstructions('hello', '', 'Rules'), 'hello');
});

test('tool search includes MCP methods, auth requires safe explicit links', () => {
  const item = { name: 'Looklook', status: 'authenticationRequired', tool_names: ['read_sessions'] };
  assert.deepEqual(filteredTools([item], 'READ_SESSIONS'), [item]);
  assert.ok(needsLogin(item));
  assert.ok(needsLogin({ auth: 'notLoggedIn' }));
  assert.equal(authLink('https://example.org/oauth'), 'https://example.org/oauth');
  for (const raw of ['javascript:void(0)', 'http://example.org', 'https://a@b/', null]) assert.equal(authLink(raw), null);
});

test('agy launch receipts never confirm child completion, including replay', async () => {
  const { conversationAgents, toolState } = await import('./chat.js');
  const block = { t: 'tool_use', name: 'Agent', id: 'child' };
  const call = { k: 'assistant', blocks: [block] };
  const receipt = { k: 'tool_result', tool_use_id: block.id, content: '', is_error: false };
  const state = (items, live, provider = 'agy') => conversationAgents(items, live, provider)[0].state;
  assert.equal(state([call], true), 'running');
  assert.equal(state([call], false), 'ended');
  for (const live of [true, false]) {
    for (const content of ['', 'Started in background', 'done']) {
      const result = { ...receipt, content };
      assert.equal(toolState(block, result, live, 'agy'), 'launched');
      assert.equal(state([call, result], live), 'launched');
    }
    assert.equal(state([call, { ...receipt, is_error: true }], live), 'failed');
    for (const provider of ['claude', 'codex']) {
      assert.equal(state([call, receipt], live, provider), 'done');
    }
    assert.equal(toolState({ name: 'Bash' }, receipt, live, 'agy'), 'ok');
  }
});

test('Opus fallback keeps the notice and the reported ID of each reply', () => {
  const original = 'claude-opus-5-6';
  const fallback = 'claude-opus-5-5';
  const reply = (model) => ({ k: 'assistant', key: model, model, blocks: [{ t: 'text', text: 'hello' }] });
  const event = { k: 'model_fallback', key: 'notice', original_model: original, fallback_model: fallback };
  const rows = chatRows([reply(original), event, reply(fallback)]);
  assert.equal(rows[0].model, original);
  assert.deepEqual(rows[1].item, event);
  assert.equal(rows[2].model, fallback);
  const options = [original, fallback].map((value) => ({ value, model: value, label: modelLabel(value) }));
  assert.equal(modelView({ model: original, actual_model: fallback, model_chosen: true }, options).mismatch, 'Opus 5.5');
});

test('Codex /new creates a worktree directly and only falls back outside Git', async () => {
  const calls = [];
  let error;
  const api = { async post(path, body) {
    calls.push([path, body]);
    if (path.endsWith('/input')) return { delivered: true };
    if (error) throw error;
    return { cwd: '/worktrees/example' };
  } };
  const create = ['/instances/i/chat/worktree', { mode: 'new' }];
  assert.deepEqual(await sendCodexNew(api, 'i', 'c'), { cwd: '/worktrees/example' });
  assert.deepEqual(calls.splice(0), [create]);

  error = { code: 'CODEX_WORKTREE_NO_REPO' };
  assert.deepEqual(await sendCodexNew(api, 'i', 'c'), { delivered: true });
  assert.deepEqual(calls.splice(0), [create, ['/instances/i/chat/input', { text: '/new', images: [], client_id: 'c' }]]);

  error = { code: 'CHAT_RUNNING' };
  await assert.rejects(sendCodexNew(api, 'i', 'c'), error);
  assert.deepEqual(calls, [create]);
});

test('continue on account switch only for an interrupted quota turn', () => {
  const idle = { phase: 'idle', codex_quota: true };
  assert.equal(quotaInterrupted('codex', idle), true);
  assert.equal(quotaInterrupted('codex', { ...idle, limit: { resume_at: 123 } }), true);
  assert.equal(quotaInterrupted('codex', { ...idle, phase: 'running' }), false);
  assert.equal(quotaInterrupted('codex', { phase: 'idle', error: 'usage limit' }), false);
  assert.equal(quotaInterrupted('agy', idle), false);
  assert.equal(quotaInterrupted('agy', { phase: 'idle', agy_quota: {} }), true);
  assert.equal(quotaInterrupted('claude', { phase: 'idle', error: 'rate_limit' }), true);
  assert.equal(quotaInterrupted('claude', { phase: 'idle' }), false);
});

test('重连时保留锚点前的历史，不重复拼迟到的分页，也不串入新会话', () => {
  const status = { session_id: 's' };
  const snap = (start, keys) => ({ status, start, items: keys.map(key => ({ key })), total: start + keys.length });
  let s = applyEvent(EMPTY, 'snapshot', snap(2, ['a', 'b', 'c']));
  const request = { session: 's', token: s.pageToken, before: 2 };
  s = applyEvent(s, 'snapshot', snap(3, ['b', 'c', 'd']));
  assert.deepEqual(s.items.map(x => x.key), ['a', 'b', 'c', 'd']);
  assert.equal(s.start, 2);
  const page = { ...snap(0, ['x', 'y']), request };
  assert.strictEqual(applyEvent(s, 'older', page), s);
  const current = { ...page, request: { ...request, token: s.pageToken } };
  s = applyEvent(s, 'older', current);
  assert.strictEqual(applyEvent(s, 'older', current), s);
  assert.equal(s.items.length, 6);
  assert.equal(applyEvent(s, 'snapshot', snap(3, ['new'])).start, 3);
  assert.equal(applyEvent(s, 'snapshot', { ...snap(3, ['b']), status: { session_id: 'other' } }).start, 3);
});

test('跨快照窗口只用两端匹配的历史补洞，保留补读期间的增量，长时间离开限制自动下载', () => {
  const status = { session_id: 'same' };
  const page = (start, keys) => ({ status, start, total: start + keys.length, items: [...keys].map(key => ({ key })) });
  const old = applyEvent(EMPTY, 'snapshot', page(10, 'ab'));
  const next = applyEvent(old, 'snapshot', page(14, 'ef'));
  const request = next.missingHistory;
  assert.deepEqual([request.start, request.before], [11, 15]);
  const live = applyEvent(next, 'items', page(16, 'g'));
  const restore = (s, keys) => applyEvent(s, 'restoreHistory', { request, page: page(11, keys) });
  const joined = restore(live, 'bcde');
  assert.equal(joined.start, 10);
  assert.equal(joined.items.map(x => x.key).join(''), 'abcdefg');
  assert.equal(restore(live, 'xcde').start, 14);
  assert.equal(restore(live, 'bcdx').start, 14);
  assert.equal(restore(applyEvent(live, 'reset'), 'bcde').start, 14);
  assert.equal(applyEvent(old, 'snapshot', page(2000, 'xy')).missingHistory, undefined);
});

test('补历史断网后可以重读，旧请求和失去权限前的结果都不能回填', () => {
  const status={session_id:'s'};
  const page=(start,keys)=>({status,start,total:start+keys.length,items:[...keys].map(key=>({key}))});
  const prior=applyEvent(EMPTY,'snapshot',page(3,'ab'));
  const live=applyEvent(prior,'snapshot',page(7,'ef'));
  const request=live.missingHistory;
  const lost=applyEvent(live,'restoreHistory',{request,page:null,retryable:true});
  assert.equal(lost.historyRetry,request);
  const retry=applyEvent(lost,'retryHistory');
  assert.notEqual(retry.missingHistory,request);
  const incoming=page(4,'bcde');
  assert.equal(applyEvent(retry,'restoreHistory',{request,page:incoming}),retry);
  const restored=applyEvent(retry,'restoreHistory',{request:retry.missingHistory,page:incoming});
  assert.equal(restored.items.map(i=>i.key).join(''),'abcdef');
  const revoked=applyEvent(retry,'revoke');
  assert.equal(revoked.items.length,0);
  assert.equal(applyEvent(revoked,'restoreHistory',{request:retry.missingHistory,page:incoming}),revoked);
  const stale=applyEvent(retry,'restoreHistory',{request:retry.missingHistory,page:page(4,'bcda'),retryable:true});
  assert.ok(!stale.historyRetry && !stale.missingHistory);
  assert.equal(stale.start,7);
});

test('agent read backoff is finite and permission errors are terminal', async () => {
  const { agentReadDelay } = await import('./chat.js');
  for (const status of [401, 403]) assert.equal(agentReadDelay({ status }, 1, true), null);
  assert.equal(agentReadDelay({ status: 404 }, 1, false), null);
  assert.equal(agentReadDelay({ status: 404 }, 1, true), 1500);
  assert.deepEqual([1, 2, 3, 4, 5].map((n) => agentReadDelay({ code: 'NETWORK' }, n, true)), [1500, 3000, 6000, 12000, null]);
});

test('subagents keep individual receipts on replay and the detail list includes more than three workers', async () => {
  const { conversationAgents } = await import('./chat.js');
  const calls = Array.from({ length: 7 }, (_, i) => ({ k: 'assistant', blocks: [
    { t: 'tool_use', id: String(i), name: 'Agent', input: { prompt: 'same' } },
  ] }));
  assert.equal(conversationAgents(calls, true, 'codex').filter((a) => a.state === 'running').length, 7);
  const results = calls.map((_, i) => ({ k: 'tool_result', tool_use_id: String(i), content: 'receipt-' + i })).reverse();
  const agents = conversationAgents([...calls, ...results], false, 'agy');
  assert.equal(agents[3].receipt, 'receipt-3');
  assert.ok(agents.every((a) => a.state === 'launched'));
});

test('skill selection keeps identity across tools, rejects collisions and changed versions', async () => {
  const { skillChoices, directorySkills, matchSkills, skillSelection, skillIssue, withSkills, verifySkills } = await import('./composerSkills.js');
  const entry = { name:'pdf', path:'/work/.agents/skills/pdf', mtime:42, source:'project', tools:['codex','agy'] };
  const data = {items:[entry]};
  const codex = [{name:'$pdf', source:'codex_repo', description:'提取文档'}];
  const agy = [{name:'/pdf'}, {name:'/compact'}, {name:'/custom',source:'project'}];
  const choices = (agent,commands,d = data) => skillChoices(commands, directorySkills(d,agent), agent);
  const result = matchSkills(choices('codex',codex), 'codex','文档');
  assert.equal(result.length,1);
  const selected = result.map(skillSelection);
  const other = choices('agy',agy);
  assert.equal(other.length,1);
  assert.equal(skillIssue(selected,other,'agy','读'), null);
  assert.equal(skillIssue(selected,other,'agy','/clear'), 'skill_conflict');
  assert.equal(skillIssue([...selected,...selected],other,'agy',''), 'skill_limit');
  assert.equal(withSkills('读',selected,'codex'),'$pdf 读');
  assert.equal(withSkills('读',selected,'agy'),'/pdf 读');
  assert.deepEqual(choices('agy',agy,{items:[entry,entry]}),[]);
  assert.deepEqual(choices('codex',[...codex,...codex]),[]);
  for (const change of [{mtime:43},{path:'/other/pdf'}]) {
    const client = { get: async path => path === 'dir' ? {items:[{...entry,...change}]} : {items:agy} };
    assert.equal(await verifySkills(client,'commands','dir','agy',selected),false);
  }
});


test('置顶技能保留来源和版本，重复选择不叠加', async () => {
  const { pinnedSkillSelection } = await import('./composerSkills.js');
  const skill = {name:'read', source:'project', path:'/p/read', mtime:42};
  const once = pinnedSkillSelection(skill, []);
  assert.deepEqual(pinnedSkillSelection(skill, once), once);
  assert.equal(pinnedSkillSelection({...skill, path:'/other'}, once).length, 2);
});
