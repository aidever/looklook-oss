import assert from 'node:assert/strict';
import test from 'node:test';
import { Marked } from 'marked';

import { createMarked, prepareStreamingMarkdown, splitSettledMarkdownPrefix } from './markdown.js';

const md = createMarked(Marked);
const parse = (s) => md.parse(s, { async: false }).trim();

test('createMarked: 全角括号与中文标点不被并进自动链接', () => {
  assert.equal(
    parse('（https://github.com/aidever/looklook-oss/actions/runs/46850109522）'),
    '<p>（<a href="https://github.com/aidever/looklook-oss/actions/runs/46850109522">https://github.com/aidever/looklook-oss/actions/runs/46850109522</a>）</p>',
  );
  assert.equal(
    parse('见 https://a.com/x，和 https://b.com/y。'),
    '<p>见 <a href="https://a.com/x">https://a.com/x</a>，和 <a href="https://b.com/y">https://b.com/y</a>。</p>',
  );
  assert.equal(
    parse('【https://a.com/x】、https://b.com/y）后面还有字'),
    '<p>【<a href="https://a.com/x">https://a.com/x</a>】、<a href="https://b.com/y">https://b.com/y</a>）后面还有字</p>',
  );
});

test('createMarked: 保留合法路径里的配对括号与中文路径', () => {
  assert.equal(
    parse('（https://en.wikipedia.org/wiki/Foo_(bar)）'),
    '<p>（<a href="https://en.wikipedia.org/wiki/Foo_(bar)">https://en.wikipedia.org/wiki/Foo_(bar)</a>）</p>',
  );
  assert.equal(
    parse('（https://a.com/x).）'),
    '<p>（<a href="https://a.com/x">https://a.com/x</a>).）</p>',
  );
  assert.equal(
    parse('https://a.com/中文路径）'),
    '<p><a href="https://a.com/%E4%B8%AD%E6%96%87%E8%B7%AF%E5%BE%84">https://a.com/中文路径</a>）</p>',
  );
  assert.equal(parse('[链接](https://a.com/x)'), '<p><a href="https://a.com/x">链接</a></p>');
});

test('splitSettledMarkdownPrefix: 在安全顶层空行拆分并保护围栏代码块与引用定义', () => {
  const short = 'hello\n\nworld';
  assert.deepEqual(splitSettledMarkdownPrefix(short), { settled: '', tail: short });

  const para1 = '这是一段已经写完的长段落，用来测试流式输出时的前缀定型拆分逻辑，确保超过最小字符阈值后能够稳定切分并由 React.memo 长期复用，不再随每个新 token 重复解析。';
  const para2 = '第二段正在流式追加的内容...';
  const doc = `${para1}\n\n${para2}`;
  const split = splitSettledMarkdownPrefix(doc);
  assert.equal(split.settled, `${para1}\n\n`);
  assert.equal(split.tail, para2);
  assert.equal(split.settled + split.tail, doc);

  // 未闭合代码块里的空行不能作为拆分点
  const openFence = `${para1}\n\n\`\`\`js\nconst a = 1;\n\nconst b = 2;`;
  const splitFence = splitSettledMarkdownPrefix(openFence);
  assert.equal(splitFence.settled, `${para1}\n\n`);
  assert.equal(splitFence.tail, '```js\nconst a = 1;\n\nconst b = 2;');

  // 闭合代码块之后的空行可以拆分
  const closedFence = `${para1}\n\n\`\`\`js\nconst a = 1;\n\nconst b = 2;\n\`\`\`\n\n继续写正文`;
  const splitClosed = splitSettledMarkdownPrefix(closedFence);
  assert.equal(splitClosed.settled, `${para1}\n\n\`\`\`js\nconst a = 1;\n\nconst b = 2;\n\`\`\`\n\n`);
  assert.equal(splitClosed.tail, '继续写正文');

  // 包含引用链接定义时回退为整段解析
  const withRef = `${para1}\n\n见 [示例][ref]\n\n[ref]: https://example.com`;
  assert.deepEqual(splitSettledMarkdownPrefix(withRef), { settled: '', tail: withRef });

  // 代码围栏里的 `[INFO]: hello` 不应触发引用链接回退
  const fencedLog = `${para1}\n\n\`\`\`log\n[INFO]: hello\n\`\`\`\n\n后续正文`;
  const splitLog = splitSettledMarkdownPrefix(fencedLog);
  assert.equal(splitLog.settled, `${para1}\n\n\`\`\`log\n[INFO]: hello\n\`\`\`\n\n`);
  assert.equal(splitLog.tail, '后续正文');

  // 行尾闭合的 `$$` 数学块应正常关闭并允许后续拆分
  const mathEndOfLine = `${para1}\n\n$$\nx = 1 $$\n\n数学块之后的正文`;
  const splitMath = splitSettledMarkdownPrefix(mathEndOfLine);
  assert.equal(splitMath.settled, `${para1}\n\n$$\nx = 1 $$\n\n`);
  assert.equal(splitMath.tail, '数学块之后的正文');

  // HTML 容器块内部空行不应切开 `<details>`（含首行同行闭合 `<summary>`）
  const detailsDoc = `${para1}\n\n<details><summary>Title</summary>\n\nBody text\n\n</details>`;
  const splitDetails = splitSettledMarkdownPrefix(detailsDoc);
  assert.equal(splitDetails.settled, `${para1}\n\n`);
  assert.equal(splitDetails.tail, '<details><summary>Title</summary>\n\nBody text\n\n</details>');

  // 大量未闭合 `[` 不得引发跨行正则回溯卡顿
  const t0 = Date.now();
  const stress = '\n[x'.repeat(20000);
  splitSettledMarkdownPrefix(stress);
  assert.ok(Date.now() - t0 < 200);
});

test('prepareStreamingMarkdown: 补全未闭合行内语法、暂缓半截表格并保护代码块与单波浪号', () => {
  // 未闭合粗体、行内代码、删除线、半截链接
  assert.equal(parse(prepareStreamingMarkdown('正在输出 **加粗内容')), '<p>正在输出 <strong>加粗内容</strong></p>');
  assert.equal(parse(prepareStreamingMarkdown('运行 `npm test')), '<p>运行 <code>npm test</code></p>');
  assert.equal(parse(prepareStreamingMarkdown('删除 ~~旧方案')), '<p>删除 <del>旧方案</del></p>');
  assert.equal(parse(prepareStreamingMarkdown('参考 [文档](https://looklook.dev/do')), '<p>参考 文档</p>');

  // 单波浪号区间不误判为删除线
  assert.equal(parse(prepareStreamingMarkdown('温度 20~25°C')), '<p>温度 20~25°C</p>');

  // 刚收到半截表格表头（无完整分隔行）时暂缓，避免闪出原始竖线
  assert.equal(prepareStreamingMarkdown('说明：\n\n| 方案 | 结论 |'), '说明：');
  assert.equal(prepareStreamingMarkdown('说明：\n\n| 方案 | 结论 |\n| --- |'), '说明：');

  // 分隔行收全后立即渲染为正式表格（含 1-2 个短横线与单元格内转义 \|）
  const readyTable = '说明：\n\n| 方案 | 结论 |\n| --- | --- |\n| A | 推荐 |';
  assert.match(parse(prepareStreamingMarkdown(readyTable)), /<table>[\s\S]*<th>方案<\/th>[\s\S]*<td>推荐<\/td>[\s\S]*<\/table>/);
  assert.match(parse(prepareStreamingMarkdown('| a | b |\n| - | - |')), /<table>[\s\S]*<th>a<\/th>/);
  assert.match(parse(prepareStreamingMarkdown('| a \\| b | c |\n| --- | --- |')), /<table>[\s\S]*<th>a \| b<\/th>[\s\S]*<th>c<\/th>/);

  // 单行管道文本后紧跟空行时不再误判为半截表格
  assert.equal(prepareStreamingMarkdown('说明：\n\n| A | B |\n'), '说明：\n\n| A | B |\n');

  // TS 联合类型与 shell 管道续行（仅单个 `|`）不会被误吞
  assert.equal(prepareStreamingMarkdown("type Status =\n  | 'loading'\n  | 'error'"), "type Status =\n  | 'loading'\n  | 'error'");
  assert.equal(prepareStreamingMarkdown('ls -la\n| grep foo'), 'ls -la\n| grep foo');

  // 数学块里的竖线矩阵不会被当成半截表格删掉
  assert.equal(prepareStreamingMarkdown('$$\n| a | b |'), '$$\n| a | b |');

  // 未闭合围栏代码块里的竖线不会被当成半截表格删掉
  const fencedPipes = '```txt\n| col1 | col2 |';
  assert.match(parse(prepareStreamingMarkdown(fencedPipes)), /<pre><code class="language-txt">\| col1 \| col2 \|/);
});
